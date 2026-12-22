// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed System D-Bus client bridge to `dev.boreal.Helper1` (`boreal-helper`)
//! and its asynchronous `dev.boreal.Helper1.Job` objects at `/dev/boreal/Helper1/jobs/<uuid>`.
//!
//! Designed to fail closed and degrade gracefully when `boreal-helper` is not installed
//! or not registered on the System D-Bus (`HelperClient::is_available() == false`).

use anyhow::{Context, Result, anyhow, bail};
use boreal_backends::traits::{UndoFeasibility, UndoPlan};
use boreal_core::paths::{HELPER_BUS_NAME, HELPER_BUS_PATH};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::debug;
use zbus::names::BusName;
use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

/// D-Bus interface name for asynchronous helper jobs exported at `/dev/boreal/Helper1/jobs/<uuid>`.
pub const HELPER_JOB_INTERFACE: &str = "dev.boreal.Helper1.Job";

/// Canonical list of all 12 methods exposed by `dev.boreal.Helper1`.
pub const HELPER1_METHODS: &[&str] = &[
    "DnfHistoryUndoPlan",
    "DnfHistoryUndoExecute",
    "DnfHistoryRollbackExecute",
    "DnfRepoAddFromFd",
    "DnfRepoRemove",
    "DnfCoprSet",
    "DnfStageLocalRpmFromFd",
    "BootcStatus",
    "BootcUpgrade",
    "BootcSwitch",
    "BootcRollback",
    "SysextRefresh",
];

/// Typed `zbus` proxy matching every method in `crates/boreal-helper/src/service.rs`.
#[zbus::proxy(
    interface = "dev.boreal.Helper1",
    default_service = "dev.boreal.Helper1",
    default_path = "/dev/boreal/Helper1"
)]
pub trait Helper1 {
    #[zbus(name = "DnfHistoryUndoPlan")]
    fn dnf_history_undo_plan(&self, tx_id: u64) -> zbus::Result<HashMap<String, OwnedValue>>;

    #[zbus(name = "DnfHistoryUndoExecute")]
    fn dnf_history_undo_execute(
        &self,
        tx_id: u64,
        skip_unavailable: bool,
        ignore_extras: bool,
    ) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "DnfHistoryRollbackExecute")]
    fn dnf_history_rollback_execute(&self, tx_id: u64) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "DnfRepoAddFromFd")]
    fn dnf_repo_add_from_fd(&self, repo_fd: Fd<'_>, slug: &str) -> zbus::Result<(bool, String)>;

    #[zbus(name = "DnfRepoRemove")]
    fn dnf_repo_remove(&self, repo_id: &str) -> zbus::Result<bool>;

    #[zbus(name = "DnfCoprSet")]
    fn dnf_copr_set(&self, owner_project: &str, enabled: bool) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "DnfStageLocalRpmFromFd")]
    fn dnf_stage_local_rpm_from_fd(&self, rpm_fd: Fd<'_>, sha256_hex: &str)
    -> zbus::Result<String>;

    #[zbus(name = "BootcStatus")]
    fn bootc_status(&self) -> zbus::Result<String>;

    #[zbus(name = "BootcUpgrade")]
    fn bootc_upgrade(&self, download_only: bool) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "BootcSwitch")]
    fn bootc_switch(&self, image_ref: &str) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "BootcRollback")]
    fn bootc_rollback(&self) -> zbus::Result<OwnedObjectPath>;

    #[zbus(name = "SysextRefresh")]
    fn sysext_refresh(&self, action: &str) -> zbus::Result<(bool, String)>;
}

/// Typed `zbus` proxy for an asynchronous `dev.boreal.Helper1.Job` object at
/// `/dev/boreal/Helper1/jobs/<uuid>`.
#[zbus::proxy(
    interface = "dev.boreal.Helper1.Job",
    default_service = "dev.boreal.Helper1"
)]
pub trait HelperJob {
    #[zbus(name = "GetStatus")]
    fn get_status(&self) -> zbus::Result<(String, i32, String, String, String)>;

    #[zbus(signal, name = "Completed")]
    fn completed(
        &self,
        ok: bool,
        exit_code: i32,
        stdout: String,
        stderr: String,
        error: String,
    ) -> zbus::Result<()>;
}

/// Decoded snapshot of a `dev.boreal.Helper1.Job` status or completion event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperJobStatus {
    pub status: String,
    pub ok: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub error: String,
}

impl HelperJobStatus {
    pub fn from_tuple(tuple: (String, i32, String, String, String)) -> Self {
        let (status, exit_code, stdout, stderr, error) = tuple;
        let ok = status == "succeeded";
        Self {
            status,
            ok,
            exit_code,
            stdout,
            stderr,
            error,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.status != "running"
    }
}

/// Decoded result of `dev.boreal.Helper1.DnfHistoryUndoPlan(tx_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperUndoPlan {
    pub tx_id: u64,
    pub feasible: bool,
    pub exit_code: i32,
    pub classification: String,
    pub stdout: String,
    pub stderr: String,
}

impl HelperUndoPlan {
    pub fn from_dbus_map(tx_id_fallback: u64, map: &HashMap<String, OwnedValue>) -> Self {
        let tx_id = map
            .get("tx_id")
            .and_then(|v| match &**v {
                Value::U64(n) => Some(*n),
                Value::U32(n) => Some(*n as u64),
                _ => None,
            })
            .unwrap_or(tx_id_fallback);
        let feasible = map
            .get("feasible")
            .and_then(|v| match &**v {
                Value::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false);
        let exit_code = map
            .get("exit_code")
            .and_then(|v| match &**v {
                Value::I32(n) => Some(*n),
                Value::I64(n) => Some(*n as i32),
                _ => None,
            })
            .unwrap_or(-1);
        let classification = map
            .get("classification")
            .and_then(|v| match &**v {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "unknown".to_string());
        let stdout = map
            .get("stdout")
            .and_then(|v| match &**v {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        let stderr = map
            .get("stderr")
            .and_then(|v| match &**v {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            })
            .unwrap_or_default();

        Self {
            tx_id,
            feasible,
            exit_code,
            classification,
            stdout,
            stderr,
        }
    }

    pub fn to_undo_plan(&self) -> UndoPlan {
        let (feasibility, summary, recommended_flags) = match self.classification.as_str() {
            "feasible_clean" => (
                UndoFeasibility::FeasibleClean,
                "Undo dry-run succeeded cleanly via boreal-helper.".to_string(),
                Vec::new(),
            ),
            "feasible_with_removals" => (
                UndoFeasibility::FeasibleWithRemovals,
                "Undo is feasible and will remove packages installed in that transaction."
                    .to_string(),
                vec!["--ignore-extras".to_string()],
            ),
            "unavailable_pruned_from_repo" => (
                UndoFeasibility::UnavailablePrunedFromRepo,
                "Some older package EVRs were pruned from rolling Fedora repositories.".to_string(),
                vec![
                    "--skip-unavailable".to_string(),
                    "--ignore-extras".to_string(),
                ],
            ),
            "blocked_protected_package" => (
                UndoFeasibility::BlockedProtectedPackage,
                "Undo blocked because it would remove a protected core system package.".to_string(),
                Vec::new(),
            ),
            _ => (
                UndoFeasibility::Unknown,
                if !self.stderr.trim().is_empty() {
                    self.stderr.trim().to_string()
                } else {
                    format!(
                        "Undo dry-run returned classification '{}' (exit {})",
                        self.classification, self.exit_code
                    )
                },
                Vec::new(),
            ),
        };

        UndoPlan {
            history_id: self.tx_id,
            feasibility,
            summary,
            would_install: Vec::new(),
            would_remove: Vec::new(),
            unavailable_packages: Vec::new(),
            blocked_protected: Vec::new(),
            recommended_flags,
        }
    }
}

#[derive(Clone)]
enum ClientTransport {
    SystemBus,
    P2P(zbus::Connection),
    Unavailable,
}

/// High-level client wrapper around `Helper1Proxy` and `HelperJobProxy`.
#[derive(Clone)]
pub struct HelperClient {
    transport: ClientTransport,
}

impl Default for HelperClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperClient {
    /// Construct a System D-Bus client targeting `dev.boreal.Helper1`.
    /// Does not connect eagerly; `is_available()` degrades gracefully if absent.
    pub fn new() -> Self {
        Self {
            transport: ClientTransport::SystemBus,
        }
    }

    /// Construct a client bound to a direct peer-to-peer `zbus::Connection` (used in tests).
    pub fn with_p2p_connection(conn: zbus::Connection) -> Self {
        Self {
            transport: ClientTransport::P2P(conn),
        }
    }

    /// Construct a client that always reports unavailable (for deterministic fallback tests).
    pub fn unavailable() -> Self {
        Self {
            transport: ClientTransport::Unavailable,
        }
    }

    /// Non-activating check whether `dev.boreal.Helper1` is owned or D-Bus activatable on System Bus.
    pub async fn is_available(&self) -> bool {
        match &self.transport {
            ClientTransport::Unavailable => false,
            ClientTransport::P2P(conn) => {
                // Verify peer responds to Introspect at `/dev/boreal/Helper1`.
                let Ok(proxy) = zbus::Proxy::new(
                    conn,
                    HELPER_BUS_NAME,
                    HELPER_BUS_PATH,
                    "org.freedesktop.DBus.Introspectable",
                )
                .await
                else {
                    return false;
                };
                proxy.call::<_, _, String>("Introspect", &()).await.is_ok()
            }
            ClientTransport::SystemBus => {
                let Ok(conn) = zbus::Connection::system().await else {
                    return false;
                };
                let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
                    return false;
                };
                let Ok(bus_name) = BusName::try_from(HELPER_BUS_NAME) else {
                    return false;
                };
                if dbus.name_has_owner(bus_name).await.unwrap_or(false) {
                    return true;
                }
                match dbus.list_activatable_names().await {
                    Ok(names) => names.iter().any(|n| n.as_str() == HELPER_BUS_NAME),
                    Err(err) => {
                        debug!(error = %err, "failed to list activatable System D-Bus names");
                        false
                    }
                }
            }
        }
    }

    async fn connection(&self) -> Result<zbus::Connection> {
        match &self.transport {
            ClientTransport::Unavailable => {
                bail!("dev.boreal.Helper1 is not installed or registered on System D-Bus")
            }
            ClientTransport::P2P(conn) => Ok(conn.clone()),
            ClientTransport::SystemBus => zbus::Connection::system()
                .await
                .context("failed to connect to System D-Bus for dev.boreal.Helper1"),
        }
    }

    /// Build a typed `Helper1Proxy` bound to `/dev/boreal/Helper1`.
    pub async fn proxy(&self) -> Result<Helper1Proxy<'static>> {
        if matches!(self.transport, ClientTransport::SystemBus) && !self.is_available().await {
            bail!("dev.boreal.Helper1 is not installed or registered on System D-Bus");
        }
        let conn = self.connection().await?;
        Helper1Proxy::new(&conn)
            .await
            .context("failed to construct dev.boreal.Helper1 proxy")
    }

    /// Build a typed `HelperJobProxy` for an exported job object path (`/dev/boreal/Helper1/jobs/<uuid>`).
    pub async fn job_proxy(&self, job_path: &OwnedObjectPath) -> Result<HelperJobProxy<'static>> {
        let conn = self.connection().await?;
        HelperJobProxy::builder(&conn)
            .path(job_path.clone())
            .with_context(|| format!("invalid helper job path '{job_path}'"))?
            .build()
            .await
            .with_context(|| format!("failed to construct HelperJobProxy for '{job_path}'"))
    }

    /// Query the current status of a helper job.
    pub async fn job_status(&self, job_path: &OwnedObjectPath) -> Result<HelperJobStatus> {
        let job = self.job_proxy(job_path).await?;
        let raw = job
            .get_status()
            .await
            .context("dev.boreal.Helper1.Job.GetStatus failed")?;
        Ok(HelperJobStatus::from_tuple(raw))
    }

    /// Race-free wait for a `dev.boreal.Helper1.Job` to finish:
    /// subscribes to `Completed` FIRST, then polls `GetStatus()` in case it already finished.
    pub async fn wait_for_job(
        &self,
        job_path: &OwnedObjectPath,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<HelperJobStatus> {
        let job = self.job_proxy(job_path).await?;
        let mut completed_stream = job
            .receive_completed()
            .await
            .context("failed to subscribe to HelperJob.Completed signal")?;

        // Race-free check: if job finished before subscription was active, return immediately.
        let initial = HelperJobStatus::from_tuple(
            job.get_status()
                .await
                .context("HelperJob.GetStatus failed")?,
        );
        if initial.is_finished() {
            return Ok(initial);
        }

        let wait_fut = async {
            while let Some(sig) = completed_stream.next().await {
                if let Ok(args) = sig.args() {
                    let status_label = if args.ok { "succeeded" } else { "failed" };
                    return Ok(HelperJobStatus {
                        status: status_label.to_string(),
                        ok: args.ok,
                        exit_code: args.exit_code,
                        stdout: args.stdout,
                        stderr: args.stderr,
                        error: args.error,
                    });
                }
            }
            // Stream closed; perform final status check.
            let final_status = HelperJobStatus::from_tuple(
                job.get_status()
                    .await
                    .context("HelperJob.GetStatus failed after signal stream ended")?,
            );
            Ok(final_status)
        };

        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);

        if let Some(tok) = cancel {
            tokio::select! {
                res = wait_fut => res,
                _ = &mut sleep => {
                    let fallback = HelperJobStatus::from_tuple(job.get_status().await?);
                    if fallback.is_finished() {
                        Ok(fallback)
                    } else {
                        Err(anyhow!("timed out waiting for helper job {job_path}"))
                    }
                }
                _ = tok.cancelled() => Err(anyhow!("wait for helper job {job_path} canceled")),
            }
        } else {
            tokio::select! {
                res = wait_fut => res,
                _ = &mut sleep => {
                    let fallback = HelperJobStatus::from_tuple(job.get_status().await?);
                    if fallback.is_finished() {
                        Ok(fallback)
                    } else {
                        Err(anyhow!("timed out waiting for helper job {job_path}"))
                    }
                }
            }
        }
    }

    // ---- Typed wrappers for all 12 `dev.boreal.Helper1` methods ----

    pub async fn dnf_history_undo_plan(&self, tx_id: u64) -> Result<HelperUndoPlan> {
        let p = self.proxy().await?;
        let raw = p
            .dnf_history_undo_plan(tx_id)
            .await
            .context("dev.boreal.Helper1.DnfHistoryUndoPlan failed")?;
        Ok(HelperUndoPlan::from_dbus_map(tx_id, &raw))
    }

    pub async fn dnf_history_undo_execute(
        &self,
        tx_id: u64,
        skip_unavailable: bool,
        ignore_extras: bool,
    ) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.dnf_history_undo_execute(tx_id, skip_unavailable, ignore_extras)
            .await
            .context("dev.boreal.Helper1.DnfHistoryUndoExecute failed")
    }

    pub async fn dnf_history_rollback_execute(&self, tx_id: u64) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.dnf_history_rollback_execute(tx_id)
            .await
            .context("dev.boreal.Helper1.DnfHistoryRollbackExecute failed")
    }

    pub async fn dnf_repo_add_from_fd(
        &self,
        repo_fd: Fd<'_>,
        slug: &str,
    ) -> Result<(bool, String)> {
        let p = self.proxy().await?;
        p.dnf_repo_add_from_fd(repo_fd, slug)
            .await
            .context("dev.boreal.Helper1.DnfRepoAddFromFd failed")
    }

    pub async fn dnf_repo_remove(&self, repo_id: &str) -> Result<bool> {
        let p = self.proxy().await?;
        p.dnf_repo_remove(repo_id)
            .await
            .context("dev.boreal.Helper1.DnfRepoRemove failed")
    }

    pub async fn dnf_copr_set(
        &self,
        owner_project: &str,
        enabled: bool,
    ) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.dnf_copr_set(owner_project, enabled)
            .await
            .context("dev.boreal.Helper1.DnfCoprSet failed")
    }

    pub async fn dnf_stage_local_rpm_from_fd(
        &self,
        rpm_fd: Fd<'_>,
        sha256_hex: &str,
    ) -> Result<String> {
        let p = self.proxy().await?;
        p.dnf_stage_local_rpm_from_fd(rpm_fd, sha256_hex)
            .await
            .context("dev.boreal.Helper1.DnfStageLocalRpmFromFd failed")
    }

    pub async fn bootc_status(&self) -> Result<String> {
        let p = self.proxy().await?;
        p.bootc_status()
            .await
            .context("dev.boreal.Helper1.BootcStatus failed")
    }

    pub async fn bootc_upgrade(&self, download_only: bool) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.bootc_upgrade(download_only)
            .await
            .context("dev.boreal.Helper1.BootcUpgrade failed")
    }

    pub async fn bootc_switch(&self, image_ref: &str) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.bootc_switch(image_ref)
            .await
            .context("dev.boreal.Helper1.BootcSwitch failed")
    }

    pub async fn bootc_rollback(&self) -> Result<OwnedObjectPath> {
        let p = self.proxy().await?;
        p.bootc_rollback()
            .await
            .context("dev.boreal.Helper1.BootcRollback failed")
    }

    pub async fn sysext_refresh(&self, action: &str) -> Result<(bool, String)> {
        let p = self.proxy().await?;
        p.sysext_refresh(action)
            .await
            .context("dev.boreal.Helper1.SysextRefresh failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;
    use tokio::net::UnixStream;
    use zbus::Guid;
    use zbus::object_server::SignalEmitter;
    use zbus::proxy::Defaults;
    use zbus::zvariant::OwnedFd;

    struct MockHelperJob;

    #[zbus::interface(name = "dev.boreal.Helper1.Job")]
    impl MockHelperJob {
        #[zbus(name = "GetStatus")]
        fn get_status(&self) -> (String, i32, String, String, String) {
            (
                "running".to_string(),
                -1,
                String::new(),
                String::new(),
                String::new(),
            )
        }

        #[zbus(signal, name = "Completed")]
        async fn completed(
            emitter: &SignalEmitter<'_>,
            ok: bool,
            exit_code: i32,
            stdout: &str,
            stderr: &str,
            error: &str,
        ) -> zbus::Result<()>;
    }

    struct MockHelper1 {
        job_path: OwnedObjectPath,
    }

    #[zbus::interface(name = "dev.boreal.Helper1")]
    impl MockHelper1 {
        #[zbus(name = "DnfHistoryUndoPlan")]
        async fn dnf_history_undo_plan(&self, tx_id: u64) -> HashMap<String, OwnedValue> {
            let mut m = HashMap::new();
            m.insert("tx_id".to_string(), OwnedValue::from(tx_id));
            m.insert("feasible".to_string(), OwnedValue::from(true));
            m.insert("exit_code".to_string(), OwnedValue::from(0i32));
            m.insert(
                "classification".to_string(),
                OwnedValue::try_from(Value::from("feasible_clean")).unwrap(),
            );
            m.insert(
                "stdout".to_string(),
                OwnedValue::try_from(Value::from("clean undo")).unwrap(),
            );
            m.insert(
                "stderr".to_string(),
                OwnedValue::try_from(Value::from("")).unwrap(),
            );
            m
        }

        #[zbus(name = "DnfHistoryUndoExecute")]
        async fn dnf_history_undo_execute(
            &self,
            _tx_id: u64,
            _skip_unavailable: bool,
            _ignore_extras: bool,
        ) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "DnfHistoryRollbackExecute")]
        async fn dnf_history_rollback_execute(&self, _tx_id: u64) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "DnfRepoAddFromFd")]
        async fn dnf_repo_add_from_fd(&self, _repo_fd: OwnedFd, slug: String) -> (bool, String) {
            (true, format!("repo-{slug}"))
        }

        #[zbus(name = "DnfRepoRemove")]
        async fn dnf_repo_remove(&self, _repo_id: String) -> bool {
            true
        }

        #[zbus(name = "DnfCoprSet")]
        async fn dnf_copr_set(&self, _owner_project: String, _enabled: bool) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "DnfStageLocalRpmFromFd")]
        async fn dnf_stage_local_rpm_from_fd(
            &self,
            _rpm_fd: OwnedFd,
            sha256_hex: String,
        ) -> String {
            format!("/var/cache/boreal-helper/rpms/{sha256_hex}.rpm")
        }

        #[zbus(name = "BootcStatus")]
        async fn bootc_status(&self) -> String {
            r#"{"kind":"BootcHost","status":{}}"#.to_string()
        }

        #[zbus(name = "BootcUpgrade")]
        async fn bootc_upgrade(&self, _download_only: bool) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "BootcSwitch")]
        async fn bootc_switch(&self, _image_ref: String) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "BootcRollback")]
        async fn bootc_rollback(&self) -> OwnedObjectPath {
            self.job_path.clone()
        }

        #[zbus(name = "SysextRefresh")]
        async fn sysext_refresh(&self, action: String) -> (bool, String) {
            (true, format!("sysext:{action}"))
        }
    }

    #[test]
    fn helper_proxy_metadata_matches_exact_dbus_contract() {
        assert_eq!(Helper1Proxy::INTERFACE.as_deref(), Some(HELPER_BUS_NAME));
        assert_eq!(Helper1Proxy::DESTINATION.as_deref(), Some(HELPER_BUS_NAME));
        assert_eq!(Helper1Proxy::PATH.as_deref(), Some(HELPER_BUS_PATH));

        assert_eq!(
            HelperJobProxy::INTERFACE.as_deref(),
            Some(HELPER_JOB_INTERFACE)
        );
        assert_eq!(
            HelperJobProxy::DESTINATION.as_deref(),
            Some(HELPER_BUS_NAME)
        );
        assert_eq!(HELPER1_METHODS.len(), 12);
    }

    #[tokio::test]
    async fn helper_client_unavailable_degrades_gracefully() {
        let client = HelperClient::unavailable();
        assert!(!client.is_available().await);
        let err = client.bootc_status().await.unwrap_err();
        assert!(err.to_string().contains("dev.boreal.Helper1"));
    }

    #[tokio::test]
    async fn helper_client_verifies_all_12_methods_and_job_signal_over_p2p_dbus() {
        let (sock_client, sock_server) = UnixStream::pair().unwrap();

        let job_path = OwnedObjectPath::try_from("/dev/boreal/Helper1/jobs/testjob123").unwrap();
        let guid = Guid::generate();

        let server_fut = zbus::connection::Builder::unix_stream(sock_server)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(
                HELPER_BUS_PATH,
                MockHelper1 {
                    job_path: job_path.clone(),
                },
            )
            .unwrap()
            .serve_at(job_path.as_str(), MockHelperJob)
            .unwrap()
            .build();

        let client_fut = zbus::connection::Builder::unix_stream(sock_client)
            .p2p()
            .build();

        let (server_conn, client_conn) = tokio::try_join!(server_fut, client_fut).unwrap();
        let client = HelperClient::with_p2p_connection(client_conn);
        assert!(client.is_available().await);

        // Verify all 12 methods on dev.boreal.Helper1 over real D-Bus wire encoding!
        let undo_plan = client.dnf_history_undo_plan(42).await.unwrap();
        assert_eq!(undo_plan.tx_id, 42);
        assert!(undo_plan.feasible);
        assert_eq!(undo_plan.classification, "feasible_clean");
        assert_eq!(
            undo_plan.to_undo_plan().feasibility,
            UndoFeasibility::FeasibleClean
        );

        assert_eq!(
            client
                .dnf_history_undo_execute(42, true, false)
                .await
                .unwrap(),
            job_path
        );
        assert_eq!(
            client.dnf_history_rollback_execute(42).await.unwrap(),
            job_path
        );

        let mut tmp_repo = NamedTempFile::new().unwrap();
        writeln!(tmp_repo, "[acme]\nname=Acme\n").unwrap();
        let (added, repo_id) = client
            .dnf_repo_add_from_fd(Fd::from(tmp_repo.as_file()), "acme")
            .await
            .unwrap();
        assert!(added);
        assert_eq!(repo_id, "repo-acme");
        assert!(client.dnf_repo_remove("repo-acme").await.unwrap());
        assert_eq!(
            client.dnf_copr_set("user/project", true).await.unwrap(),
            job_path
        );

        let mut tmp_rpm = NamedTempFile::new().unwrap();
        tmp_rpm.write_all(b"\xed\xab\xee\xdbdummy").unwrap();
        let staged = client
            .dnf_stage_local_rpm_from_fd(Fd::from(tmp_rpm.as_file()), "deadbeef")
            .await
            .unwrap();
        assert!(staged.ends_with("deadbeef.rpm"));

        assert!(client.bootc_status().await.unwrap().contains("BootcHost"));
        assert_eq!(client.bootc_upgrade(true).await.unwrap(), job_path);
        assert_eq!(
            client
                .bootc_switch("ghcr.io/ublue-os/bluefin:stable")
                .await
                .unwrap(),
            job_path
        );
        assert_eq!(client.bootc_rollback().await.unwrap(), job_path);
        let (ok, detail) = client.sysext_refresh("refresh").await.unwrap();
        assert!(ok);
        assert_eq!(detail, "sysext:refresh");

        // Verify HelperJobProxy.GetStatus + Completed signal delivery!
        let initial = client.job_status(&job_path).await.unwrap();
        assert_eq!(initial.status, "running");

        let wait_client = client.clone();
        let wait_path = job_path.clone();
        let waiter = tokio::spawn(async move {
            wait_client
                .wait_for_job(&wait_path, Duration::from_secs(5), None)
                .await
        });

        // Give subscriber a brief moment to register before emitting Completed.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let iface_ref = server_conn
            .object_server()
            .interface::<_, MockHelperJob>(job_path.as_str())
            .await
            .unwrap();
        MockHelperJob::completed(iface_ref.signal_emitter(), true, 0, "done-stdout", "", "")
            .await
            .unwrap();

        let done = waiter.await.unwrap().unwrap();
        assert!(done.ok);
        assert_eq!(done.exit_code, 0);
        assert_eq!(done.stdout, "done-stdout");
        assert_eq!(done.status, "succeeded");
    }
}
