// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `AtomicBackend` supporting both `bootc` OCI bootable containers and `rpm-ostree`
//! (`org.projectatomic.rpmostree1`) deployments.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::traits::{
    BackendBase, BackendHealth, OsDeployment, OsDeploymentBackend, OsDeploymentStatus,
};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use boreal_core::BackendCaps;
use boreal_core::paths::{HELPER_BUS_NAME, HELPER_BUS_PATH, OSTREE_BOOTED_MARKER};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

pub const RPM_OSTREE_BUS_NAME: &str = "org.projectatomic.rpmostree1";
pub const RPM_OSTREE_SYSROOT_PATH: &str = "/org/projectatomic/rpmostree1/Sysroot";
pub const RPM_OSTREE_SYSROOT_IFACE: &str = "org.projectatomic.rpmostree1.Sysroot";
pub const RPM_OSTREE_OS_IFACE: &str = "org.projectatomic.rpmostree1.OS";

/// Root JSON document produced by `bootc status --format=json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcHost {
    #[serde(default)]
    pub api_version: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub spec: BootcHostSpec,
    #[serde(default)]
    pub status: BootcHostStatus,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcHostSpec {
    #[serde(default)]
    pub image: Option<BootcImageReference>,
    #[serde(default)]
    pub boot_order: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcHostStatus {
    #[serde(default)]
    pub staged: Option<BootcBootEntry>,
    #[serde(default)]
    pub booted: Option<BootcBootEntry>,
    #[serde(default)]
    pub rollback: Option<BootcBootEntry>,
    #[serde(default)]
    pub rollback_queued: bool,
    #[serde(default)]
    pub is_container: bool,
    #[serde(default)]
    pub type_field: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcBootEntry {
    #[serde(default)]
    pub image: Option<BootcImageStatus>,
    #[serde(default)]
    pub cached_update: Option<BootcImageStatus>,
    #[serde(default)]
    pub incompatible: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub ostree: Option<BootcOstreeEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcImageStatus {
    #[serde(default)]
    pub image: BootcImageReference,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub image_digest: Option<String>,
    #[serde(default)]
    pub architecture: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcImageReference {
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub transport: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootcOstreeEntry {
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub deploy_serial: Option<u32>,
    #[serde(default)]
    pub stateroot: Option<String>,
}

/// Parse `bootc status --format=json` into a strongly typed `BootcHost`.
pub fn parse_bootc_status_json(json: &str) -> Result<BootcHost> {
    serde_json::from_str::<BootcHost>(json).context("failed to parse `bootc status --format=json`")
}

impl BootcHost {
    pub fn to_os_deployment_status(&self) -> OsDeploymentStatus {
        let booted = self
            .status
            .booted
            .as_ref()
            .map(|e| bootc_entry_to_deployment(e, "booted", true, false, false));
        let staged = self
            .status
            .staged
            .as_ref()
            .map(|e| bootc_entry_to_deployment(e, "staged", false, true, false));
        let rollback = self
            .status
            .rollback
            .as_ref()
            .map(|e| bootc_entry_to_deployment(e, "rollback", false, false, true));

        let mut deployments = Vec::new();
        if let Some(s) = &staged {
            deployments.push(s.clone());
        }
        if let Some(b) = &booted {
            deployments.push(b.clone());
        }
        if let Some(r) = &rollback {
            deployments.push(r.clone());
        }

        OsDeploymentStatus {
            backend: "bootc".to_string(),
            booted,
            staged,
            rollback,
            deployments,
            transaction_in_progress: false,
        }
    }
}

fn bootc_entry_to_deployment(
    entry: &BootcBootEntry,
    fallback_id: &str,
    booted: bool,
    staged: bool,
    rollback: bool,
) -> OsDeployment {
    let img = entry.image.as_ref();
    let id = entry
        .ostree
        .as_ref()
        .and_then(|o| o.checksum.clone())
        .or_else(|| img.and_then(|i| i.image_digest.clone()))
        .unwrap_or_else(|| fallback_id.to_string());

    OsDeployment {
        id,
        image_ref: img.map(|i| i.image.image.clone()).filter(|s| !s.is_empty()),
        image_digest: img.and_then(|i| i.image_digest.clone()),
        version: img.and_then(|i| i.version.clone()),
        timestamp: img.and_then(|i| i.timestamp.clone()),
        booted,
        staged,
        rollback,
        pinned: entry.pinned,
        incompatible: entry.incompatible,
        origin: img
            .map(|i| i.image.transport.clone())
            .filter(|s| !s.is_empty()),
        layered_packages: Vec::new(),
    }
}

/// Validate an OCI container image reference before passing it to `boreal-helper` `BootcSwitch`.
///
/// Rejects transport smuggling (`oci-archive:`, `dir:`, `docker-daemon:`, leading `-`, whitespace).
pub fn validate_oci_registry_ref(image_ref: &str) -> Result<&str> {
    let trimmed = image_ref.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        bail!("OCI image reference must be 1..=512 characters");
    }
    if trimmed.starts_with('-') || trimmed.chars().any(char::is_whitespace) {
        bail!("OCI image reference contains forbidden leading dash or whitespace");
    }
    for forbidden in [
        "oci-archive:",
        "dir:",
        "docker-archive:",
        "docker-daemon:",
        "containers-storage:",
        "file:",
        "..",
    ] {
        if trimmed.contains(forbidden) {
            bail!("OCI image reference contains forbidden transport or traversal token");
        }
    }
    if !trimmed.contains('/') {
        bail!("OCI image reference must include a registry/repository path");
    }
    Ok(trimmed)
}

/// Unified Atomic OS backend managing both `bootc` and `rpm-ostree`.
pub struct AtomicBackend {
    prefer_bootc: bool,
    breaker: CircuitBreaker,
}

impl AtomicBackend {
    pub fn new(prefer_bootc: bool) -> Self {
        Self {
            prefer_bootc,
            breaker: CircuitBreaker::new("atomic", CircuitConfig::default()),
        }
    }

    pub fn is_ostree_booted() -> bool {
        Path::new(OSTREE_BOOTED_MARKER).exists()
    }

    /// Query `bootc` status via `dev.boreal.Helper1.BootcStatus` (preferred) or direct CLI fallback.
    pub async fn bootc_status(&self) -> Result<BootcHost> {
        if let Ok(conn) = zbus::Connection::system().await
            && let Ok(proxy) =
                zbus::Proxy::new(&conn, HELPER_BUS_NAME, HELPER_BUS_PATH, HELPER_BUS_NAME).await
            && let Ok(json) = proxy.call::<_, _, String>("BootcStatus", &()).await
        {
            return parse_bootc_status_json(&json);
        }

        let output = tokio::process::Command::new("/usr/bin/bootc")
            .args(["status", "--format=json"])
            .output()
            .await
            .context("failed to execute `/usr/bin/bootc status --format=json`")?;
        if !output.status.success() {
            bail!(
                "bootc status exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_bootc_status_json(&String::from_utf8_lossy(&output.stdout))
    }

    /// Delegate `bootc upgrade [--download-only]` to `dev.boreal.Helper1.BootcUpgrade`.
    pub async fn bootc_upgrade(&self, download_only: bool) -> Result<OwnedObjectPath> {
        let conn = zbus::Connection::system().await?;
        let proxy =
            zbus::Proxy::new(&conn, HELPER_BUS_NAME, HELPER_BUS_PATH, HELPER_BUS_NAME).await?;
        let job: OwnedObjectPath = proxy
            .call("BootcUpgrade", &(download_only,))
            .await
            .context("dev.boreal.Helper1.BootcUpgrade failed")?;
        Ok(job)
    }

    /// Delegate `bootc switch --transport registry -- <ref>` to `dev.boreal.Helper1.BootcSwitch`.
    pub async fn bootc_switch(&self, image_ref: &str) -> Result<OwnedObjectPath> {
        let validated = validate_oci_registry_ref(image_ref)?;
        let conn = zbus::Connection::system().await?;
        let proxy =
            zbus::Proxy::new(&conn, HELPER_BUS_NAME, HELPER_BUS_PATH, HELPER_BUS_NAME).await?;
        let job: OwnedObjectPath = proxy
            .call("BootcSwitch", &(validated,))
            .await
            .context("dev.boreal.Helper1.BootcSwitch failed")?;
        Ok(job)
    }

    /// Delegate `bootc rollback` to `dev.boreal.Helper1.BootcRollback`.
    pub async fn bootc_rollback(&self) -> Result<OwnedObjectPath> {
        let conn = zbus::Connection::system().await?;
        let proxy =
            zbus::Proxy::new(&conn, HELPER_BUS_NAME, HELPER_BUS_PATH, HELPER_BUS_NAME).await?;
        let job: OwnedObjectPath = proxy
            .call("BootcRollback", &())
            .await
            .context("dev.boreal.Helper1.BootcRollback failed")?;
        Ok(job)
    }

    /// Query `org.projectatomic.rpmostree1.Sysroot` properties over System D-Bus.
    pub async fn rpm_ostree_status(&self) -> Result<OsDeploymentStatus> {
        let conn = zbus::Connection::system()
            .await
            .context("failed to connect to System D-Bus for rpm-ostree")?;
        let sysroot = zbus::Proxy::new(
            &conn,
            RPM_OSTREE_BUS_NAME,
            RPM_OSTREE_SYSROOT_PATH,
            RPM_OSTREE_SYSROOT_IFACE,
        )
        .await?;

        let raw_deployments: Vec<HashMap<String, OwnedValue>> = sysroot
            .get_property("Deployments")
            .await
            .context("failed to read rpm-ostree Sysroot.Deployments")?;
        let active_tx: String = sysroot
            .get_property("ActiveTransactionPath")
            .await
            .unwrap_or_default();

        let mut deployments = Vec::with_capacity(raw_deployments.len());
        let mut booted = None;
        let mut staged = None;
        let mut rollback = None;

        for (idx, d) in raw_deployments.into_iter().enumerate() {
            let id = ov_str(&d, "id")
                .or_else(|| ov_str(&d, "checksum"))
                .unwrap_or_else(|| format!("deployment-{idx}"));
            let is_booted = ov_bool(&d, "booted").unwrap_or(false);
            let is_staged = ov_bool(&d, "staged").unwrap_or(false);
            let is_pinned = ov_bool(&d, "pinned").unwrap_or(false);
            let origin = ov_str(&d, "origin");
            let container_ref = ov_str(&d, "container-image-reference");
            let version = ov_str(&d, "version");
            let digest =
                ov_str(&d, "container-image-reference-digest").or_else(|| ov_str(&d, "checksum"));
            let timestamp = ov_u64(&d, "timestamp").map(|ts| ts.to_string());
            let layered_packages = ov_str_list(&d, "requested-packages");

            let is_rollback = !is_booted && !is_staged && idx > 0 && rollback.is_none();
            let dep = OsDeployment {
                id,
                image_ref: container_ref,
                image_digest: digest,
                version,
                timestamp,
                booted: is_booted,
                staged: is_staged,
                rollback: is_rollback,
                pinned: is_pinned,
                incompatible: false,
                origin,
                layered_packages,
            };
            if is_booted {
                booted = Some(dep.clone());
            } else if is_staged {
                staged = Some(dep.clone());
            } else if is_rollback {
                rollback = Some(dep.clone());
            }
            deployments.push(dep);
        }

        Ok(OsDeploymentStatus {
            backend: "rpm-ostree".to_string(),
            booted,
            staged,
            rollback,
            deployments,
            transaction_in_progress: !active_tx.is_empty(),
        })
    }

    /// Register client and invoke an `org.projectatomic.rpmostree1.OS` method, returning
    /// the peer-to-peer D-Bus transaction socket address.
    pub async fn rpm_ostree_os_call(
        &self,
        method: &str,
        options: HashMap<String, OwnedValue>,
    ) -> Result<String> {
        let conn = zbus::Connection::system().await?;
        let sysroot = zbus::Proxy::new(
            &conn,
            RPM_OSTREE_BUS_NAME,
            RPM_OSTREE_SYSROOT_PATH,
            RPM_OSTREE_SYSROOT_IFACE,
        )
        .await?;

        let mut client_opts: HashMap<&str, Value<'_>> = HashMap::new();
        client_opts.insert("id", Value::from("dev.boreal.Store"));
        let _: zbus::Result<()> = sysroot.call("RegisterClient", &(client_opts,)).await;

        let booted_os: OwnedObjectPath = sysroot
            .get_property("Booted")
            .await
            .context("rpm-ostree Sysroot.Booted property unavailable")?;
        let os_proxy = zbus::Proxy::new(
            &conn,
            RPM_OSTREE_BUS_NAME,
            booted_os.as_ref(),
            RPM_OSTREE_OS_IFACE,
        )
        .await?;

        let tx_addr: String = os_proxy
            .call(method, &(options,))
            .await
            .with_context(|| format!("rpm-ostree OS.{method} failed"))?;
        Ok(tx_addr)
    }
}

#[async_trait]
impl BackendBase for AtomicBackend {
    fn id(&self) -> &'static str {
        if self.prefer_bootc {
            "bootc"
        } else {
            "rpm-ostree"
        }
    }

    fn display_name(&self) -> &'static str {
        if self.prefer_bootc {
            "Fedora Atomic (bootc)"
        } else {
            "Fedora Atomic (rpm-ostree)"
        }
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::OFFLINE_UPDATES | BackendCaps::HISTORY_READ | BackendCaps::ROLLBACK_DOWNGRADE
    }

    fn health(&self) -> BackendHealth {
        if !Self::is_ostree_booted() {
            return BackendHealth::Unavailable {
                reason: "Host is not booted into an OSTree/bootc Atomic image".to_string(),
            };
        }
        self.breaker.health()
    }
}

#[async_trait]
impl OsDeploymentBackend for AtomicBackend {
    async fn status(&self) -> Result<OsDeploymentStatus> {
        if self.prefer_bootc {
            match self.bootc_status().await {
                Ok(host) => Ok(host.to_os_deployment_status()),
                Err(_) => self.rpm_ostree_status().await,
            }
        } else {
            self.rpm_ostree_status().await
        }
    }

    async fn check_upgrade(&self) -> Result<Option<String>> {
        if self.prefer_bootc {
            let host = self.bootc_status().await?;
            let next = host
                .status
                .booted
                .and_then(|b| b.cached_update)
                .and_then(|u| u.version.or(u.image_digest));
            Ok(next)
        } else {
            let mut opts = HashMap::new();
            opts.insert("check-only".to_string(), OwnedValue::from(true));
            let tx_addr = self.rpm_ostree_os_call("Upgrade", opts).await?;
            Ok(Some(tx_addr))
        }
    }

    async fn stage_upgrade(&self, download_only: bool) -> Result<String> {
        if self.prefer_bootc {
            let job = self.bootc_upgrade(download_only).await?;
            Ok(job.to_string())
        } else {
            let mut opts = HashMap::new();
            opts.insert("download-only".to_string(), OwnedValue::from(download_only));
            self.rpm_ostree_os_call("Upgrade", opts).await
        }
    }

    async fn switch_image(&self, oci_image_ref: &str) -> Result<String> {
        let validated = validate_oci_registry_ref(oci_image_ref)?;
        if self.prefer_bootc {
            let job = self.bootc_switch(validated).await?;
            Ok(job.to_string())
        } else {
            Err(anyhow!(
                "OCI image switching is only supported via bootc; requested {validated}"
            ))
        }
    }

    async fn pin_deployment(&self, deployment_id: &str, pinned: bool) -> Result<()> {
        let conn = zbus::Connection::system().await?;
        let sysroot = zbus::Proxy::new(
            &conn,
            RPM_OSTREE_BUS_NAME,
            RPM_OSTREE_SYSROOT_PATH,
            RPM_OSTREE_SYSROOT_IFACE,
        )
        .await?;
        let booted_os: OwnedObjectPath = sysroot.get_property("Booted").await?;
        let os_proxy = zbus::Proxy::new(
            &conn,
            RPM_OSTREE_BUS_NAME,
            booted_os.as_ref(),
            RPM_OSTREE_OS_IFACE,
        )
        .await?;
        let _tx: String = os_proxy
            .call(
                "Pin",
                &(deployment_id, pinned, HashMap::<&str, Value<'_>>::new()),
            )
            .await
            .context("rpm-ostree OS.Pin failed")?;
        Ok(())
    }

    async fn rollback(&self) -> Result<String> {
        if self.prefer_bootc {
            let job = self.bootc_rollback().await?;
            Ok(job.to_string())
        } else {
            self.rpm_ostree_os_call("Rollback", HashMap::new()).await
        }
    }
}

fn ov_str(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    match &**map.get(key)? {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn ov_bool(map: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    match &**map.get(key)? {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

fn ov_u64(map: &HashMap<String, OwnedValue>, key: &str) -> Option<u64> {
    match &**map.get(key)? {
        Value::U64(n) => Some(*n),
        Value::U32(n) => Some(*n as u64),
        _ => None,
    }
}

fn ov_str_list(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    let Some(v) = map.get(key) else {
        return Vec::new();
    };
    let Value::Array(arr) = &**v else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|e| match e {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_bootc_status_json_shape() {
        let sample = r#"{
          "apiVersion": "org.containers.bootc/v1",
          "kind": "BootcHost",
          "spec": {
            "image": {
              "image": "ghcr.io/ublue-os/bluefin:stable",
              "transport": "registry"
            }
          },
          "status": {
            "booted": {
              "image": {
                "image": {
                  "image": "ghcr.io/ublue-os/bluefin:stable",
                  "transport": "registry"
                },
                "version": "45.20261220.0",
                "timestamp": "2026-12-20T05:00:00Z",
                "imageDigest": "sha256:abcdef0123456789"
              },
              "pinned": true,
              "incompatible": false
            },
            "staged": {
              "image": {
                "image": {
                  "image": "ghcr.io/ublue-os/bluefin:stable",
                  "transport": "registry"
                },
                "version": "45.20261222.0",
                "imageDigest": "sha256:999999"
              },
              "pinned": false,
              "incompatible": false
            },
            "rollback": {
              "image": {
                "image": {
                  "image": "ghcr.io/ublue-os/bluefin:stable",
                  "transport": "registry"
                },
                "version": "45.20261215.0",
                "imageDigest": "sha256:111111"
              },
              "pinned": false,
              "incompatible": true
            }
          }
        }"#;

        let host = parse_bootc_status_json(sample).unwrap();
        let st = host.to_os_deployment_status();
        assert_eq!(st.backend, "bootc");
        assert_eq!(st.deployments.len(), 3);
        assert!(st.booted.as_ref().unwrap().pinned);
        assert_eq!(
            st.staged.as_ref().unwrap().version.as_deref(),
            Some("45.20261222.0")
        );
        assert!(st.rollback.as_ref().unwrap().incompatible);
    }

    #[test]
    fn rejects_oci_transport_smuggling() {
        assert!(validate_oci_registry_ref("ghcr.io/ublue-os/bluefin:stable").is_ok());
        assert!(validate_oci_registry_ref("oci-archive:/tmp/evil.tar").is_err());
        assert!(validate_oci_registry_ref("dir:/tmp/evil").is_err());
        assert!(validate_oci_registry_ref("--transport=dir").is_err());
    }
}
