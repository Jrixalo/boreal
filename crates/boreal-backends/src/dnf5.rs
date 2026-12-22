// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `Dnf5Backend` over `org.rpm.dnf.v0` (`dnf5daemon-server`) via `zbus`.
//!
//! Enforces all Fedora 45 live-verified safety invariants:
//! - Ephemeral `DnfSessionGuard` guaranteeing `close_session()` on completion/error/drop.
//! - Closed 17-key `SafeDnfConfigKey` enum (never sends `optional_metadata_types` inside `"config"`).
//! - Deadlock-free `Rpm.list_fd` non-blocking pipe streaming with 1 MiB pipe buffer,
//!   pre-subscribed `write_to_fd_finished`, immediate write-FD close, `with_src: false`,
//!   `latest-limit: 1`, 25s stall watchdog, and `/usr/bin/*` + `/usr/sbin/*` binary extraction.
//! - Live `Introspect()` signature detection for `Offline.clean_with_options(a{sv})` vs `Offline.clean()`.
//! - Async `repo_key_import_request` handler defaulting strictly to `confirmed = false`.
//! - 3-path repository scanner + Fedora GPG keyring check (`/usr/share/pki/rpm-gpg/`).
//! - Non-destructive `fcntl(F_GETLK)` lock probing and unprivileged `dnf5 needs-restarting --json`.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::traits::{
    BackendBase, BackendHealth, CatalogBackend, HistoryEntry, HistoryPackageChange, PackageDelta,
    PlanFailure, RepoDescriptor, ResolvedPlan, SolverRemediation, TransactionBackend, TxOperation,
    TxOutcome, TxProgress, TxPrompt, TxRequest, UndoFeasibility, UndoPlan, UpdateItem,
};
use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use boreal_core::paths::{
    DNF5_HISTORY_DIR, DNF5_LOCK_PATHS, DNF5_REPOS_DIRS, DNF5_REPOS_OVERRIDE, FEDORA_GPG_DIR,
    LOCAL_GPG_DIR, RPMDB_DIR,
};
use boreal_core::{
    AdvisoryPackage, AdvisoryRecord, BackendCaps, InstallScope, PackageRecord, SourceKind,
    TrustTier, normalize_search_key,
};
use futures_util::StreamExt;
use ini::Ini;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rustix::pipe::{PipeFlags, fcntl_setpipe_size, pipe_with};
use rustix::process::{Flock, FlockType, fcntl_getlk};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::unix::AsyncFd;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use zbus::zvariant::{Dict, Fd, OwnedObjectPath, OwnedValue, Value};

pub const DNF5_BUS_NAME: &str = "org.rpm.dnf.v0";
pub const DNF5_SESSION_MANAGER_PATH: &str = "/org/rpm/dnf/v0";
pub const DNF5_IFACE_SESSION_MANAGER: &str = "org.rpm.dnf.v0.SessionManager";
pub const DNF5_IFACE_BASE: &str = "org.rpm.dnf.v0.Base";
pub const DNF5_IFACE_REPO: &str = "org.rpm.dnf.v0.rpm.Repo";
pub const DNF5_IFACE_RPM: &str = "org.rpm.dnf.v0.rpm.Rpm";
pub const DNF5_IFACE_GOAL: &str = "org.rpm.dnf.v0.Goal";
pub const DNF5_IFACE_ADVISORY: &str = "org.rpm.dnf.v0.Advisory";
pub const DNF5_IFACE_HISTORY: &str = "org.rpm.dnf.v0.History";
pub const DNF5_IFACE_GROUP: &str = "org.rpm.dnf.v0.comps.Group";
pub const DNF5_IFACE_OFFLINE: &str = "org.rpm.dnf.v0.Offline";

/// Protected packages that Boreal will never silently erase in a 1-click swap.
const PROTECTED_PACKAGES: &[&str] = &[
    "systemd",
    "glibc",
    "dnf5",
    "kernel",
    "kernel-core",
    "gnome-shell",
    "plasma-desktop",
    "cosmic-session",
    "cosmic-comp",
    "sudo",
    "rpm",
];

/// Closed 17-key allowlist of unprivileged `open_session.config` keys verified live from
/// Fedora 45 `dnf5daemon-server` (`Session::setup_base()`).
///
/// Sending any key outside this set triggers non-interactive `org.rpm.dnf.v0.base.Config.override`
/// (`auth_admin`) and fails. `optional_metadata_types` MUST NEVER be placed inside `"config"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeDnfConfigKey {
    AllowDowngrade,
    AllowVendorChange,
    Best,
    CleanRequirementsOnRemove,
    DisableExcludes,
    ExcludeFromWeak,
    ExcludeFromWeakAutodetect,
    IgnoreArch,
    InstallonlyLimit,
    InstallonlyPkgs,
    InstallWeakDeps,
    KeepCache,
    ModuleObsoletes,
    ModuleStreamSwitch,
    MultilibPolicy,
    ProtectRunningKernel,
    Strict,
}

impl SafeDnfConfigKey {
    pub const ALL: [Self; 17] = [
        Self::AllowDowngrade,
        Self::AllowVendorChange,
        Self::Best,
        Self::CleanRequirementsOnRemove,
        Self::DisableExcludes,
        Self::ExcludeFromWeak,
        Self::ExcludeFromWeakAutodetect,
        Self::IgnoreArch,
        Self::InstallonlyLimit,
        Self::InstallonlyPkgs,
        Self::InstallWeakDeps,
        Self::KeepCache,
        Self::ModuleObsoletes,
        Self::ModuleStreamSwitch,
        Self::MultilibPolicy,
        Self::ProtectRunningKernel,
        Self::Strict,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::AllowDowngrade => "allow_downgrade",
            Self::AllowVendorChange => "allow_vendor_change",
            Self::Best => "best",
            Self::CleanRequirementsOnRemove => "clean_requirements_on_remove",
            Self::DisableExcludes => "disable_excludes",
            Self::ExcludeFromWeak => "exclude_from_weak",
            Self::ExcludeFromWeakAutodetect => "exclude_from_weak_autodetect",
            Self::IgnoreArch => "ignorearch",
            Self::InstallonlyLimit => "installonly_limit",
            Self::InstallonlyPkgs => "installonlypkgs",
            Self::InstallWeakDeps => "install_weak_deps",
            Self::KeepCache => "keepcache",
            Self::ModuleObsoletes => "module_obsoletes",
            Self::ModuleStreamSwitch => "module_stream_switch",
            Self::MultilibPolicy => "multilib_policy",
            Self::ProtectRunningKernel => "protect_running_kernel",
            Self::Strict => "strict",
        }
    }
}

/// Typed options for `org.rpm.dnf.v0.SessionManager.open_session`.
#[derive(Debug, Clone)]
pub struct OpenSessionOptions {
    pub load_system_repo: bool,
    pub load_available_repos: bool,
    /// Strictly restricted to the 17 allowlisted unprivileged keys.
    pub config: BTreeMap<SafeDnfConfigKey, String>,
    /// Optional top-level `optional_metadata_types` (NEVER placed inside `"config"`!).
    pub optional_metadata_types: Option<Vec<String>>,
    pub releasever: Option<String>,
    pub locale: Option<String>,
}

impl Default for OpenSessionOptions {
    fn default() -> Self {
        Self {
            load_system_repo: true,
            load_available_repos: true,
            config: BTreeMap::new(),
            optional_metadata_types: None,
            releasever: None,
            locale: None,
        }
    }
}

impl OpenSessionOptions {
    pub fn system_only() -> Self {
        Self {
            load_system_repo: true,
            load_available_repos: false,
            ..Self::default()
        }
    }

    pub fn repos_metadata_only() -> Self {
        Self {
            load_system_repo: false,
            load_available_repos: false,
            ..Self::default()
        }
    }

    /// Build the D-Bus `a{sv}` option map for `open_session`.
    pub fn to_dbus_dict(&self) -> HashMap<String, OwnedValue> {
        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        map.insert(
            "load_system_repo".to_string(),
            OwnedValue::from(self.load_system_repo),
        );
        map.insert(
            "load_available_repos".to_string(),
            OwnedValue::from(self.load_available_repos),
        );
        if !self.config.is_empty() {
            let cfg: HashMap<String, String> = self
                .config
                .iter()
                .map(|(k, v)| (k.as_key().to_string(), v.clone()))
                .collect();
            let dict = Dict::from(cfg);
            if let Ok(ov) = Value::Dict(dict).try_to_owned() {
                map.insert("config".to_string(), ov);
            }
        }
        if let Some(meta_types) = &self.optional_metadata_types
            && let Ok(ov) = Value::from(meta_types.clone()).try_to_owned()
        {
            map.insert("optional_metadata_types".to_string(), ov);
        }
        if let Some(rv) = &self.releasever
            && let Ok(ov) = Value::from(rv.as_str()).try_to_owned()
        {
            map.insert("releasever".to_string(), ov);
        }
        if let Some(loc) = &self.locale
            && let Ok(ov) = Value::from(loc.as_str()).try_to_owned()
        {
            map.insert("locale".to_string(), ov);
        }
        map
    }
}

/// Lightweight, cloneable handle to an active `DnfSessionGuard` session.
#[derive(Debug, Clone)]
pub struct DnfSessionHandle {
    conn: zbus::Connection,
    path: OwnedObjectPath,
}

impl DnfSessionHandle {
    pub fn connection(&self) -> &zbus::Connection {
        &self.conn
    }

    pub fn path(&self) -> &OwnedObjectPath {
        &self.path
    }
}

/// Ephemeral RAII guard around an `org.rpm.dnf.v0` session.
///
/// Guarantees `SessionManager.close_session` is called on completion, error, or drop,
/// preventing `dnf5daemon-server` from holding ~219 MiB idle RSS.
pub struct DnfSessionGuard {
    conn: zbus::Connection,
    path: OwnedObjectPath,
    closed: Arc<AtomicBool>,
}

impl DnfSessionGuard {
    pub async fn open(conn: &zbus::Connection, opts: OpenSessionOptions) -> Result<Self> {
        let proxy = zbus::Proxy::new(
            conn,
            DNF5_BUS_NAME,
            DNF5_SESSION_MANAGER_PATH,
            DNF5_IFACE_SESSION_MANAGER,
        )
        .await
        .context("failed to construct dnf5daemon SessionManager proxy")?;

        let dbus_opts = opts.to_dbus_dict();
        let path: OwnedObjectPath = proxy
            .call("open_session", &(dbus_opts,))
            .await
            .context("org.rpm.dnf.v0.SessionManager.open_session failed")?;

        debug!(session = %path, "opened ephemeral dnf5daemon session");
        Ok(Self {
            conn: conn.clone(),
            path,
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn handle(&self) -> DnfSessionHandle {
        DnfSessionHandle {
            conn: self.conn.clone(),
            path: self.path.clone(),
        }
    }

    pub fn path(&self) -> &OwnedObjectPath {
        &self.path
    }

    pub fn connection(&self) -> &zbus::Connection {
        &self.conn
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Explicitly close the session on `dnf5daemon-server`.
    pub async fn close(self) -> Result<bool> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(true);
        }
        close_session_raw(&self.conn, &self.path).await
    }
}

impl Drop for DnfSessionGuard {
    fn drop(&mut self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let conn = self.conn.clone();
        let path = self.path.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(err) = close_session_raw(&conn, &path).await {
                    warn!(session = %path, error = %err, "best-effort drop close_session failed");
                }
            });
        }
    }
}

async fn close_session_raw(conn: &zbus::Connection, path: &OwnedObjectPath) -> Result<bool> {
    let proxy = zbus::Proxy::new(
        conn,
        DNF5_BUS_NAME,
        DNF5_SESSION_MANAGER_PATH,
        DNF5_IFACE_SESSION_MANAGER,
    )
    .await?;
    let ok: bool = proxy.call("close_session", &(path,)).await?;
    debug!(session = %path, closed = ok, "closed ephemeral dnf5daemon session");
    Ok(ok)
}

/// Live-probed runtime signature for `org.rpm.dnf.v0.Offline.clean*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineCleanSignature {
    /// Compiled daemon matches real Fedora 45 behavior: `clean_with_options(a{sv})` and `clean()`.
    CleanWithOptionsTakesDict,
    /// Fallback if a daemon ever exposes `clean(a{sv})` instead.
    CleanTakesDict,
    /// Fallback calling zero-arg `clean()`.
    CleanNoArgs,
}

/// Parse Introspect XML for `org.rpm.dnf.v0.Offline` to detect real compiled method signatures.
pub fn parse_offline_clean_introspection(xml: &str) -> OfflineCleanSignature {
    let Some(iface_start) = xml.find("name=\"org.rpm.dnf.v0.Offline\"") else {
        return OfflineCleanSignature::CleanWithOptionsTakesDict;
    };
    let rest = &xml[iface_start..];
    let iface_end = rest.find("</interface>").unwrap_or(rest.len());
    let iface = &rest[..iface_end];

    let method_has_in_dict = |method_name: &str| -> Option<bool> {
        let needle = format!("name=\"{method_name}\"");
        let start = iface.find(&needle)?;
        let mrest = &iface[start..];
        let mend = mrest.find("</method>").unwrap_or(mrest.len());
        let body = &mrest[..mend];
        // Check for an `in` arg of type `a{sv}` (or implicit direction=in when direction omitted on method arg).
        let has_dict_in = body.lines().any(|line| {
            line.contains("<arg")
                && line.contains("a{sv}")
                && (line.contains("direction=\"in\"") || !line.contains("direction=\"out\""))
        });
        Some(has_dict_in)
    };

    if method_has_in_dict("clean_with_options") == Some(true) {
        OfflineCleanSignature::CleanWithOptionsTakesDict
    } else if method_has_in_dict("clean") == Some(true) {
        OfflineCleanSignature::CleanTakesDict
    } else {
        OfflineCleanSignature::CleanNoArgs
    }
}

/// Options controlling `Rpm.list_fd` pipe streaming.
#[derive(Debug, Clone)]
pub struct RpmListOptions {
    pub scope: String,
    pub patterns: Vec<String>,
    pub repos: Vec<String>,
    pub arches: Vec<String>,
    pub with_src: bool,
    pub latest_limit: Option<i32>,
    pub package_attrs: Vec<String>,
    pub stall_timeout: Duration,
}

impl Default for RpmListOptions {
    fn default() -> Self {
        Self {
            scope: "all".to_string(),
            patterns: Vec::new(),
            repos: Vec::new(),
            arches: Vec::new(),
            with_src: false,
            latest_limit: Some(1),
            package_attrs: vec![
                "name".into(),
                "epoch".into(),
                "version".into(),
                "release".into(),
                "evr".into(),
                "arch".into(),
                "repo_id".into(),
                "from_repo_id".into(),
                "is_installed".into(),
                "download_size".into(),
                "install_size".into(),
                "summary".into(),
                "url".into(),
                "license".into(),
                "sourcerpm".into(),
                "reason".into(),
                "buildtime".into(),
                "install_time".into(),
                "files".into(),
            ],
            stall_timeout: Duration::from_secs(25),
        }
    }
}

/// One RPM package record decoded from `Rpm.list_fd` NDJSON pipe output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamedRpmPackage {
    pub name: String,
    pub epoch: String,
    pub version: String,
    pub release: String,
    pub evr: String,
    pub arch: String,
    pub repo_id: String,
    pub from_repo_id: Option<String>,
    pub is_installed: bool,
    pub download_size: u64,
    pub install_size: u64,
    pub summary: String,
    pub url: Option<String>,
    pub license: Option<String>,
    pub source_rpm: Option<String>,
    pub reason: String,
    pub build_time: i64,
    pub install_time: i64,
    /// Extracted `/usr/bin/*` and `/usr/sbin/*` full executable paths.
    pub binary_paths: Vec<String>,
    /// Extracted basenames (e.g. `rg` from `/usr/bin/rg`).
    pub binary_names: Vec<String>,
    /// True if package exposes shared libraries in `/usr/lib*/lib*.so*`.
    pub provides_shared_libs: bool,
}

impl StreamedRpmPackage {
    pub fn to_package_record(&self) -> PackageRecord {
        let evr = if !self.evr.is_empty() {
            self.evr.clone()
        } else if !self.epoch.is_empty() && self.epoch != "0" {
            format!("{}:{}-{}", self.epoch, self.version, self.release)
        } else {
            format!("{}-{}", self.version, self.release)
        };
        let origin = if self.is_installed {
            self.from_repo_id
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self.repo_id.clone())
        } else {
            self.repo_id.clone()
        };

        PackageRecord {
            package_id: 0,
            app_id: 0,
            source_kind: SourceKind::Rpm,
            origin,
            pkg_name: self.name.clone(),
            pkg_name_norm: normalize_search_key(&self.name),
            arch: self.arch.clone(),
            scope: InstallScope::System,
            branch: String::new(),
            ref_string: format!("{}-{}.{}", self.name, evr, self.arch),
            is_installed: self.is_installed,
            installed_evr: if self.is_installed {
                Some(evr.clone())
            } else {
                None
            },
            available_evr: if !self.is_installed { Some(evr) } else { None },
            has_update: false,
            install_reason: self.reason.clone(),
            download_bytes: self.download_size as i64,
            install_bytes: self.install_size as i64,
            license_spdx: self.license.clone(),
            summary: self.summary.clone(),
            homepage_url: self.url.clone(),
            source_rpm: self.source_rpm.clone(),
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: self.build_time,
            install_time: self.install_time,
            provenance_json: None,
        }
    }
}

/// Comps group metadata returned by `org.rpm.dnf.v0.comps.Group.list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompsGroup {
    pub group_id: String,
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub uservisible: bool,
    pub packages: Vec<String>,
}

/// Offline transaction state returned by `org.rpm.dnf.v0.Offline.get_status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineStatus {
    pub pending: bool,
    pub status: Option<String>,
    pub raw_fields: BTreeMap<String, String>,
}

/// Incoming OpenPGP repository key import prompt from `Base::repo_key_import_request`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpgKeyImportRequest {
    pub session_path: String,
    pub key_id: String,
    pub user_ids: Vec<String>,
    pub key_fingerprint: String,
    pub key_url: String,
    pub timestamp: i64,
}

/// Information about a process holding a DNF5 or RPM database lock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockHolder {
    pub path: PathBuf,
    pub pid: i32,
    pub cmdline: String,
    pub lock_type: String,
}

/// Result from unprivileged `dnf5 needs-restarting --json` (and optional `-s --json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeedsRestartingStatus {
    pub reboot_required: bool,
    pub exit_code: i32,
    pub packages: Vec<String>,
    pub services: Vec<String>,
    pub documentation: Option<String>,
}

/// Fedora GPG keyring inspection result (`/usr/share/pki/rpm-gpg/` with `/etc/pki/rpm-gpg/` fallback).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpgKeyringInfo {
    pub primary_dir: PathBuf,
    pub fallback_dir: PathBuf,
    pub primary_exists: bool,
    pub fallback_exists: bool,
    pub fedora_keys: Vec<PathBuf>,
    pub local_keys: Vec<PathBuf>,
}

struct NonBlockingPipe(OwnedFd);

impl AsRawFd for NonBlockingPipe {
    fn as_raw_fd(&self) -> std::os::unix::io::RawFd {
        self.0.as_raw_fd()
    }
}

/// `Dnf5Backend` communicating with `org.rpm.dnf.v0` over System D-Bus.
pub struct Dnf5Backend {
    breaker: CircuitBreaker,
    session_mutex: Arc<AsyncMutex<()>>,
    offline_clean_sig: Arc<AsyncMutex<Option<OfflineCleanSignature>>>,
}

impl Default for Dnf5Backend {
    fn default() -> Self {
        Self::new()
    }
}

impl Dnf5Backend {
    pub fn new() -> Self {
        Self {
            breaker: CircuitBreaker::new("dnf5", CircuitConfig::default()),
            session_mutex: Arc::new(AsyncMutex::new(())),
            offline_clean_sig: Arc::new(AsyncMutex::new(None)),
        }
    }

    pub fn with_circuit_config(config: CircuitConfig) -> Self {
        Self {
            breaker: CircuitBreaker::new("dnf5", config),
            session_mutex: Arc::new(AsyncMutex::new(())),
            offline_clean_sig: Arc::new(AsyncMutex::new(None)),
        }
    }

    /// Execute an async closure inside a serialized, ephemeral `DnfSessionGuard` that
    /// unconditionally calls `close_session()` on completion or error.
    ///
    /// Preflights `dnf5daemon` availability before touching D-Bus so non-Fedora hosts
    /// (or Fedora hosts without `dnf5daemon-server`) get an actionable error instead of
    /// a raw `org.rpm.dnf.v0.SessionManager.open_session failed`.
    pub async fn with_session<T, F, Fut>(&self, opts: OpenSessionOptions, f: F) -> Result<T>
    where
        F: FnOnce(DnfSessionHandle) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        if let Err(message) = crate::host::check_rpm_backend_available(
            crate::host::dnf5daemon_available().await,
            crate::host::host_is_fedora_family(),
        ) {
            return Err(anyhow!(message));
        }
        let _lock = self.session_mutex.lock().await;
        let conn = zbus::Connection::system()
            .await
            .context("failed to connect to System D-Bus for dnf5daemon")?;
        let session = DnfSessionGuard::open(&conn, opts).await?;
        let outcome = f(session.handle()).await;
        let close_res = session.close().await;
        if let Err(err) = close_res {
            warn!(error = %err, "dnf5daemon close_session returned error");
        }
        outcome
    }

    /// Probe the live `dnf5daemon-server` session via `Introspect()` to verify whether
    /// `Offline.clean_with_options(a{sv})` or `Offline.clean()` is compiled into the daemon.
    pub async fn probe_offline_clean_signature(&self) -> Result<OfflineCleanSignature> {
        if let Some(cached) = *self.offline_clean_sig.lock().await {
            return Ok(cached);
        }
        let sig = self
            .with_session(
                OpenSessionOptions::repos_metadata_only(),
                |session| async move {
                    let intro_proxy = zbus::Proxy::new(
                        session.connection(),
                        DNF5_BUS_NAME,
                        session.path().as_ref(),
                        "org.freedesktop.DBus.Introspectable",
                    )
                    .await?;
                    let xml: String = intro_proxy.call("Introspect", &()).await?;
                    Ok(parse_offline_clean_introspection(&xml))
                },
            )
            .await?;
        *self.offline_clean_sig.lock().await = Some(sig);
        Ok(sig)
    }

    /// Clean a staged dnf5 offline transaction using the live-probed `Offline.clean*` signature.
    pub async fn clean_offline(&self, interactive: bool) -> Result<(bool, String)> {
        let sig = self.probe_offline_clean_signature().await?;
        self.with_session(
            OpenSessionOptions::repos_metadata_only(),
            |session| async move {
                let proxy = zbus::Proxy::new(
                    session.connection(),
                    DNF5_BUS_NAME,
                    session.path().as_ref(),
                    DNF5_IFACE_OFFLINE,
                )
                .await?;
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("interactive", Value::from(interactive));
                let res: (bool, String) = match sig {
                    OfflineCleanSignature::CleanWithOptionsTakesDict => {
                        proxy.call("clean_with_options", &(opts,)).await?
                    }
                    OfflineCleanSignature::CleanTakesDict => proxy.call("clean", &(opts,)).await?,
                    OfflineCleanSignature::CleanNoArgs => proxy.call("clean", &()).await?,
                };
                Ok(res)
            },
        )
        .await
    }

    /// Subscribe to `Base::repo_key_import_request` on `session` BEFORE triggering repo loads or
    /// transactions. Any timeout, channel close, or handler error strictly replies `confirmed = false`.
    pub async fn spawn_key_import_handler<F, Fut>(
        session: &DnfSessionHandle,
        timeout: Duration,
        mut handler: F,
    ) -> Result<tokio::task::JoinHandle<()>>
    where
        F: FnMut(GpgKeyImportRequest) -> Fut + Send + 'static,
        Fut: Future<Output = Result<bool>> + Send + 'static,
    {
        let conn = session.connection().clone();
        let expected_path = session.path().clone();
        let base_proxy =
            zbus::Proxy::new(&conn, DNF5_BUS_NAME, expected_path.clone(), DNF5_IFACE_BASE).await?;
        let mut stream = base_proxy.receive_signal("repo_key_import_request").await?;
        let repo_proxy =
            zbus::Proxy::new(&conn, DNF5_BUS_NAME, expected_path.clone(), DNF5_IFACE_REPO).await?;

        let handle = tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                let Ok((sess_path, key_id, user_ids, key_fingerprint, key_url, timestamp)) = msg
                    .body()
                    .deserialize::<(OwnedObjectPath, String, Vec<String>, String, String, i64)>()
                else {
                    continue;
                };
                if sess_path != expected_path {
                    continue;
                }
                let req = GpgKeyImportRequest {
                    session_path: sess_path.to_string(),
                    key_id: key_id.clone(),
                    user_ids,
                    key_fingerprint,
                    key_url,
                    timestamp,
                };
                // Fail-closed: strictly default to `confirmed = false` on timeout or error!
                let confirmed = match tokio::time::timeout(timeout, handler(req)).await {
                    Ok(Ok(true)) => true,
                    Ok(Ok(false)) => false,
                    Ok(Err(err)) => {
                        warn!(key_id = %key_id, error = %err, "GPG key prompt handler errored; denying import");
                        false
                    }
                    Err(_) => {
                        warn!(key_id = %key_id, "GPG key prompt timed out; denying import");
                        false
                    }
                };
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("interactive", Value::from(true));
                if let Err(err) = repo_proxy
                    .call::<_, _, ()>(
                        "confirm_key_with_options",
                        &(key_id.as_str(), confirmed, opts),
                    )
                    .await
                {
                    warn!(key_id = %key_id, error = %err, "confirm_key_with_options failed");
                }
            }
        });

        Ok(handle)
    }

    /// Scan all 3 Fedora 45 repository paths (`/usr/share/dnf5/repos.d`, `/etc/distro.repos.d`,
    /// `/etc/yum.repos.d`) plus `/etc/dnf/repos.override.d/99-config_manager.repo`.
    pub fn scan_repo_files() -> Vec<RepoDescriptor> {
        let repo_dirs: Vec<PathBuf> = DNF5_REPOS_DIRS.iter().map(PathBuf::from).collect();
        Self::scan_repo_files_in(&repo_dirs, Path::new(DNF5_REPOS_OVERRIDE))
    }

    /// Testable 3-path repository scanner over explicit directories and override file.
    pub fn scan_repo_files_in(repo_dirs: &[PathBuf], override_file: &Path) -> Vec<RepoDescriptor> {
        let mut by_id: BTreeMap<String, RepoDescriptor> = BTreeMap::new();

        for dir in repo_dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "repo"))
                .collect();
            paths.sort();

            for path in paths {
                let Ok(conf) = Ini::load_from_file(&path) else {
                    continue;
                };
                for (sec_opt, props) in conf.iter() {
                    let Some(repo_id) = sec_opt else {
                        continue;
                    };
                    let repo_id = repo_id.trim();
                    if repo_id.is_empty() {
                        continue;
                    }
                    let mut raw_options = BTreeMap::new();
                    for (k, v) in props.iter() {
                        raw_options.insert(k.to_string(), v.to_string());
                    }

                    let name = props
                        .get("name")
                        .map(str::to_string)
                        .unwrap_or_else(|| repo_id.to_string());
                    let enabled = props.get("enabled").map(parse_ini_bool).unwrap_or(true);
                    let gpgcheck = props.get("gpgcheck").map(parse_ini_bool);
                    let gpgkey: Vec<String> = props
                        .get("gpgkey")
                        .map(|s| s.split_whitespace().map(str::to_string).collect())
                        .unwrap_or_default();
                    let is_official = is_official_fedora_repo(repo_id, &gpgkey);
                    let trust_tier = classify_rpm_repo_trust(repo_id, is_official, gpgcheck);

                    by_id.insert(
                        repo_id.to_string(),
                        RepoDescriptor {
                            id: repo_id.to_string(),
                            name,
                            source_kind: SourceKind::Rpm,
                            scope: InstallScope::System,
                            enabled,
                            url: props.get("baseurl").map(str::to_string),
                            metalink: props.get("metalink").map(str::to_string),
                            mirrorlist: props.get("mirrorlist").map(str::to_string),
                            gpgcheck,
                            gpgkey,
                            file_path: Some(path.clone()),
                            is_official,
                            is_oci: false,
                            trust_tier,
                            raw_options,
                        },
                    );
                }
            }
        }

        // Apply config-manager overrides from `/etc/dnf/repos.override.d/99-config_manager.repo`.
        if override_file.is_file()
            && let Ok(overrides) = Ini::load_from_file(override_file)
        {
            for (sec_opt, props) in overrides.iter() {
                let Some(repo_id) = sec_opt else {
                    continue;
                };
                if let Some(repo) = by_id.get_mut(repo_id.trim()) {
                    for (k, v) in props.iter() {
                        repo.raw_options.insert(k.to_string(), v.to_string());
                        if k.eq_ignore_ascii_case("enabled") {
                            repo.enabled = parse_ini_bool(v);
                        } else if k.eq_ignore_ascii_case("gpgcheck") {
                            repo.gpgcheck = Some(parse_ini_bool(v));
                        }
                    }
                }
            }
        }

        by_id.into_values().collect()
    }

    /// Inspect Fedora's official GPG keyring (`/usr/share/pki/rpm-gpg/`, fallback `/etc/pki/rpm-gpg/`).
    pub fn scan_gpg_keyrings() -> GpgKeyringInfo {
        let primary_dir = PathBuf::from(FEDORA_GPG_DIR);
        let fallback_dir = PathBuf::from(LOCAL_GPG_DIR);
        let fedora_keys = list_gpg_keys_in(&primary_dir);
        let local_keys = list_gpg_keys_in(&fallback_dir);
        GpgKeyringInfo {
            primary_exists: primary_dir.is_dir(),
            fallback_exists: fallback_dir.is_dir(),
            primary_dir,
            fallback_dir,
            fedora_keys,
            local_keys,
        }
    }

    /// Query repositories from live `dnf5daemon` (`org.rpm.dnf.v0.rpm.Repo.list`), enriched with
    /// filesystem 3-path metadata when available.
    pub async fn list_repos_dbus(&self) -> Result<Vec<RepoDescriptor>> {
        let fs_map: HashMap<String, RepoDescriptor> = Self::scan_repo_files()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();

        self.with_session(
            OpenSessionOptions::repos_metadata_only(),
            |session| async move {
                let proxy = zbus::Proxy::new(
                    session.connection(),
                    DNF5_BUS_NAME,
                    session.path().as_ref(),
                    DNF5_IFACE_REPO,
                )
                .await?;

                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("enable_disable", Value::from("all"));
                opts.insert(
                    "repo_attrs",
                    Value::from(vec![
                        "id".to_string(),
                        "name".to_string(),
                        "enabled".to_string(),
                        "metalink".to_string(),
                        "mirrorlist".to_string(),
                        "baseurl".to_string(),
                        "gpgcheck".to_string(),
                        "gpgkey".to_string(),
                        "repofile".to_string(),
                    ]),
                );

                let raw_repos: Vec<HashMap<String, OwnedValue>> =
                    proxy.call("list", &(opts,)).await?;

                let mut out = Vec::with_capacity(raw_repos.len());
                for item in raw_repos {
                    let id = extract_string(&item, "id").unwrap_or_default();
                    if id.is_empty() {
                        continue;
                    }
                    let fs_entry = fs_map.get(&id);
                    let name = extract_string(&item, "name")
                        .filter(|s| !s.is_empty())
                        .or_else(|| fs_entry.map(|r| r.name.clone()))
                        .unwrap_or_else(|| id.clone());
                    let enabled = extract_bool(&item, "enabled")
                        .or_else(|| fs_entry.map(|r| r.enabled))
                        .unwrap_or(false);
                    let gpgcheck = extract_bool(&item, "gpgcheck")
                        .or_else(|| fs_entry.and_then(|r| r.gpgcheck));
                    let mut gpgkey = extract_string_list(&item, "gpgkey");
                    if gpgkey.is_empty()
                        && let Some(fe) = fs_entry
                    {
                        gpgkey = fe.gpgkey.clone();
                    }
                    let file_path = extract_string(&item, "repofile")
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| fs_entry.and_then(|r| r.file_path.clone()));
                    let url = extract_string_list(&item, "baseurl")
                        .into_iter()
                        .next()
                        .or_else(|| extract_string(&item, "baseurl").filter(|s| !s.is_empty()))
                        .or_else(|| fs_entry.and_then(|r| r.url.clone()));
                    let metalink = extract_string(&item, "metalink")
                        .filter(|s| !s.is_empty())
                        .or_else(|| fs_entry.and_then(|r| r.metalink.clone()));
                    let mirrorlist = extract_string(&item, "mirrorlist")
                        .filter(|s| !s.is_empty())
                        .or_else(|| fs_entry.and_then(|r| r.mirrorlist.clone()));
                    let is_official = is_official_fedora_repo(&id, &gpgkey);
                    let trust_tier = classify_rpm_repo_trust(&id, is_official, gpgcheck);

                    out.push(RepoDescriptor {
                        id,
                        name,
                        source_kind: SourceKind::Rpm,
                        scope: InstallScope::System,
                        enabled,
                        url,
                        metalink,
                        mirrorlist,
                        gpgcheck,
                        gpgkey,
                        file_path,
                        is_official,
                        is_oci: false,
                        trust_tier,
                        raw_options: fs_entry.map(|r| r.raw_options.clone()).unwrap_or_default(),
                    });
                }
                Ok(out)
            },
        )
        .await
    }

    /// Deadlock-free `Rpm.list_fd` pipe streaming with `AsyncFd`, 1 MiB pipe buffer,
    /// pre-subscribed `write_to_fd_finished`, immediate write-FD close, `with_src: false`,
    /// `latest-limit: 1`, 25s stall watchdog, and `/usr/bin/*` + `/usr/sbin/*` extraction.
    pub async fn list_available_and_installed_stream(
        &self,
        list_opts: RpmListOptions,
    ) -> Result<Vec<StreamedRpmPackage>> {
        let session_opts = match list_opts.scope.as_str() {
            "installed" => OpenSessionOptions::system_only(),
            _ => OpenSessionOptions::default(),
        };

        self.with_session(session_opts, |session| async move {
            Self::stream_rpm_list_fd_on_session(&session, list_opts).await
        })
        .await
    }

    async fn stream_rpm_list_fd_on_session(
        session: &DnfSessionHandle,
        list_opts: RpmListOptions,
    ) -> Result<Vec<StreamedRpmPackage>> {
        let rpm_proxy = zbus::Proxy::new(
            session.connection(),
            DNF5_BUS_NAME,
            session.path().as_ref(),
            DNF5_IFACE_RPM,
        )
        .await?;

        // 1. Subscribe to `write_to_fd_finished` BEFORE invoking `Rpm.list_fd`!
        let mut finished_stream = rpm_proxy.receive_signal("write_to_fd_finished").await?;

        // 2. Create non-blocking CLOEXEC pipe and enlarge buffer to 1 MiB (best-effort).
        let (read_fd, write_fd) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)
            .context("pipe_with(NONBLOCK | CLOEXEC) failed")?;
        let _ = fcntl_setpipe_size(&read_fd, 1024 * 1024);

        // 3. Spawn async NDJSON reader BEFORE sending `write_fd` so pipe never fills & deadlocks!
        let stall_timeout = list_opts.stall_timeout;
        let reader_task =
            tokio::spawn(async move { drain_ndjson_pipe(read_fd, stall_timeout).await });

        // 4. Build `list_fd` options enforcing `with_src: false` and optional `latest-limit`.
        let mut dbus_opts: HashMap<&str, Value<'_>> = HashMap::new();
        dbus_opts.insert("scope", Value::from(list_opts.scope.as_str()));
        dbus_opts.insert("with_src", Value::from(list_opts.with_src));
        if let Some(limit) = list_opts.latest_limit {
            dbus_opts.insert("latest-limit", Value::from(limit));
        }
        if !list_opts.patterns.is_empty() {
            dbus_opts.insert("patterns", Value::from(list_opts.patterns.clone()));
        }
        if !list_opts.repos.is_empty() {
            dbus_opts.insert("repo", Value::from(list_opts.repos.clone()));
        }
        if !list_opts.arches.is_empty() {
            dbus_opts.insert("arch", Value::from(list_opts.arches.clone()));
        }
        dbus_opts.insert(
            "package_attrs",
            Value::from(list_opts.package_attrs.clone()),
        );

        let transfer_id_res: zbus::Result<String> = rpm_proxy
            .call("list_fd", &(dbus_opts, Fd::from(&write_fd)))
            .await;

        // 5. Immediately close our local write end as soon as `list_fd` returns so EOF propagates!
        drop(write_fd);

        let transfer_id = transfer_id_res.context("org.rpm.dnf.v0.rpm.Rpm.list_fd failed")?;

        // 6. Wait for both pipe EOF and matching `write_to_fd_finished` signal concurrently.
        let finished_fut = async {
            let wait_limit = stall_timeout.max(Duration::from_secs(30));
            tokio::time::timeout(wait_limit, async {
                while let Some(msg) = finished_stream.next().await {
                    if let Ok((success, tid, error_msg)) =
                        msg.body().deserialize::<(bool, String, String)>()
                        && tid == transfer_id
                    {
                        return Ok::<(bool, String), anyhow::Error>((success, error_msg));
                    }
                }
                Err(anyhow!(
                    "write_to_fd_finished signal stream ended before transfer {transfer_id}"
                ))
            })
            .await
            .map_err(|_| anyhow!("timed out waiting for write_to_fd_finished ({transfer_id})"))?
        };

        let (reader_res, signal_res) = tokio::join!(reader_task, finished_fut);
        let packages = reader_res.context("list_fd reader task panicked")??;
        let (success, error_msg) = signal_res?;
        if !success {
            return Err(anyhow!(
                "dnf5daemon list_fd transfer {transfer_id} failed: {error_msg}"
            ));
        }
        Ok(packages)
    }

    /// List available RPM upgrades via `Rpm.list_fd` (`scope = "upgrades"`).
    pub async fn list_upgrades(&self) -> Result<Vec<UpdateItem>> {
        let mut opts = RpmListOptions {
            scope: "upgrades".to_string(),
            with_src: false,
            latest_limit: Some(1),
            ..RpmListOptions::default()
        };
        // Include `files` so TwoLaneClassifier can detect shared libraries (`lib*.so*`).
        if !opts.package_attrs.iter().any(|a| a == "files") {
            opts.package_attrs.push("files".to_string());
        }
        let pkgs = self.list_available_and_installed_stream(opts).await?;
        let mut updates = Vec::with_capacity(pkgs.len());
        for p in pkgs {
            let evr = if !p.evr.is_empty() {
                p.evr.clone()
            } else {
                format!("{}-{}", p.version, p.release)
            };
            updates.push(UpdateItem {
                canonical_id: format!("rpm:{}", p.name),
                pkg_name: p.name.clone(),
                arch: p.arch.clone(),
                source_kind: SourceKind::Rpm,
                origin: p.repo_id.clone(),
                scope: InstallScope::System,
                installed_evr: None,
                available_evr: evr,
                download_bytes: p.download_size,
                install_bytes: p.install_size,
                is_security: false,
                advisory_ids: Vec::new(),
                requires_reboot_hint: false,
                provides_shared_libs: p.provides_shared_libs,
                summary: p.summary,
                categories: Vec::new(),
            });
        }
        Ok(updates)
    }

    /// List security & update advisories via `org.rpm.dnf.v0.Advisory.list`.
    pub async fn list_advisories_filtered(
        &self,
        availability: &str,
    ) -> Result<Vec<AdvisoryRecord>> {
        let avail = availability.to_string();
        self.with_session(OpenSessionOptions::default(), |session| async move {
            let proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_ADVISORY,
            )
            .await?;

            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("availability", Value::from(avail.as_str()));
            opts.insert(
                "advisory_attrs",
                Value::from(vec![
                    "advisoryid".to_string(),
                    "name".to_string(),
                    "title".to_string(),
                    "type".to_string(),
                    "severity".to_string(),
                    "description".to_string(),
                    "buildtime".to_string(),
                    "references".to_string(),
                    "collections".to_string(),
                ]),
            );

            let raw: Vec<HashMap<String, OwnedValue>> = proxy.call("list", &(opts,)).await?;
            let mut records = Vec::with_capacity(raw.len());
            for adv in raw {
                let advisory_id = extract_string(&adv, "name")
                    .or_else(|| extract_string(&adv, "advisoryid"))
                    .unwrap_or_default();
                if advisory_id.is_empty() {
                    continue;
                }
                let advisory_type = extract_string(&adv, "type")
                    .unwrap_or_else(|| "bugfix".to_string())
                    .to_ascii_lowercase();
                let severity = extract_string(&adv, "severity")
                    .unwrap_or_else(|| "none".to_string())
                    .to_ascii_lowercase();
                let title = extract_string(&adv, "title").unwrap_or_default();
                let description = extract_string(&adv, "description").unwrap_or_default();
                let issued_at = extract_i64(&adv, "buildtime").unwrap_or(0);

                let (cve_ids, bz_ids, bodhi_url) = parse_advisory_references(adv.get("references"));
                let packages = parse_advisory_collections(adv.get("collections"));

                records.push(AdvisoryRecord {
                    advisory_id,
                    advisory_type,
                    severity,
                    title,
                    description,
                    issued_at,
                    cve_ids,
                    bz_ids,
                    bodhi_url,
                    packages,
                });
            }
            Ok(records)
        })
        .await
    }

    /// List DNF5 transaction history via `org.rpm.dnf.v0.History.list`.
    pub async fn list_history_entries(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        self.with_session(OpenSessionOptions::system_only(), |session| async move {
            let proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_HISTORY,
            )
            .await?;

            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("limit", Value::from(limit as i64));
            opts.insert("include_packages", Value::from(true));
            opts.insert(
                "transaction_attrs",
                Value::from(vec![
                    "id".to_string(),
                    "start".to_string(),
                    "end".to_string(),
                    "user_id".to_string(),
                    "description".to_string(),
                    "status".to_string(),
                    "releasever".to_string(),
                    "comment".to_string(),
                ]),
            );
            opts.insert(
                "package_attrs",
                Value::from(vec![
                    "name".to_string(),
                    "arch".to_string(),
                    "evr".to_string(),
                    "repo_id".to_string(),
                    "action".to_string(),
                    "reason".to_string(),
                ]),
            );

            let raw_txs: Vec<HashMap<String, OwnedValue>> = proxy.call("list", &(opts,)).await?;
            let mut entries = Vec::with_capacity(raw_txs.len());
            for tx in raw_txs {
                let id = extract_u64(&tx, "id").unwrap_or(0);
                let start_time = extract_i64(&tx, "start").unwrap_or(0);
                let end_time = extract_i64(&tx, "end").unwrap_or(0);
                let user_id = extract_u64(&tx, "user_id").unwrap_or(0) as u32;
                let description = extract_string(&tx, "description").unwrap_or_default();
                let status = extract_string(&tx, "status").unwrap_or_else(|| "unknown".into());
                let releasever = extract_string(&tx, "releasever").filter(|s| !s.is_empty());
                let comment = extract_string(&tx, "comment").filter(|s| !s.is_empty());

                let mut changes = Vec::new();
                for bucket in ["installed", "removed", "upgraded", "downgraded"] {
                    if let Some(val) = tx.get(bucket) {
                        parse_history_bucket(val, bucket, &mut changes);
                    }
                }

                entries.push(HistoryEntry {
                    id,
                    start_time,
                    end_time,
                    user_id,
                    description,
                    status,
                    releasever,
                    comment,
                    changes,
                });
            }
            Ok(entries)
        })
        .await
    }

    /// List comps groups via `org.rpm.dnf.v0.comps.Group.list`.
    pub async fn list_groups(&self) -> Result<Vec<CompsGroup>> {
        self.with_session(OpenSessionOptions::default(), |session| async move {
            let proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_GROUP,
            )
            .await?;

            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("scope", Value::from("all"));
            opts.insert(
                "attributes",
                Value::from(vec![
                    "groupid".to_string(),
                    "name".to_string(),
                    "description".to_string(),
                    "installed".to_string(),
                    "uservisible".to_string(),
                    "packages".to_string(),
                ]),
            );

            let raw: Vec<HashMap<String, OwnedValue>> = proxy.call("list", &(opts,)).await?;
            let mut groups = Vec::with_capacity(raw.len());
            for g in raw {
                let group_id = extract_string(&g, "groupid").unwrap_or_default();
                if group_id.is_empty() {
                    continue;
                }
                groups.push(CompsGroup {
                    group_id,
                    name: extract_string(&g, "name").unwrap_or_default(),
                    description: extract_string(&g, "description").unwrap_or_default(),
                    installed: extract_bool(&g, "installed").unwrap_or(false),
                    uservisible: extract_bool(&g, "uservisible").unwrap_or(true),
                    packages: extract_string_list(&g, "packages"),
                });
            }
            Ok(groups)
        })
        .await
    }

    /// Query `org.rpm.dnf.v0.Offline.get_status`.
    pub async fn offline_status(&self) -> Result<OfflineStatus> {
        self.with_session(
            OpenSessionOptions::repos_metadata_only(),
            |session| async move {
                let proxy = zbus::Proxy::new(
                    session.connection(),
                    DNF5_BUS_NAME,
                    session.path().as_ref(),
                    DNF5_IFACE_OFFLINE,
                )
                .await?;

                let (pending, raw): (bool, HashMap<String, OwnedValue>) =
                    proxy.call("get_status", &()).await?;
                let status = extract_string(&raw, "status");
                let mut raw_fields = BTreeMap::new();
                for (k, v) in raw {
                    raw_fields.insert(k, owned_value_to_string(&v));
                }
                Ok(OfflineStatus {
                    pending,
                    status,
                    raw_fields,
                })
            },
        )
        .await
    }

    /// Resolve a read-only transaction goal via `Goal.resolve` (reading `"package_size"` and
    /// `"install_size"`), classifying solver failures generically without any hardcoded
    /// Fedora-Legal-forbidden third-party repository/codec names.
    pub async fn plan_goal(
        &self,
        req: &TxRequest,
    ) -> std::result::Result<ResolvedPlan, PlanFailure> {
        let mut session_opts = OpenSessionOptions::default();
        if let Some(weak) = req.install_weak_deps {
            session_opts.config.insert(
                SafeDnfConfigKey::InstallWeakDeps,
                if weak { "True" } else { "False" }.to_string(),
            );
        }
        if let Some(clean_req) = req.clean_requirements_on_remove {
            session_opts.config.insert(
                SafeDnfConfigKey::CleanRequirementsOnRemove,
                if clean_req { "True" } else { "False" }.to_string(),
            );
        }

        let req_clone = req.clone();
        let res = self
            .with_session(session_opts, |session| async move {
                let rpm_proxy = zbus::Proxy::new(
                    session.connection(),
                    DNF5_BUS_NAME,
                    session.path().as_ref(),
                    DNF5_IFACE_RPM,
                )
                .await?;
                let goal_proxy = zbus::Proxy::new(
                    session.connection(),
                    DNF5_BUS_NAME,
                    session.path().as_ref(),
                    DNF5_IFACE_GOAL,
                )
                .await?;

                queue_rpm_goal(&rpm_proxy, &req_clone).await?;

                let mut resolve_opts: HashMap<&str, Value<'_>> = HashMap::new();
                resolve_opts.insert("allow_erasing", Value::from(req_clone.allow_erasing));
                resolve_opts.insert("interactive", Value::from(false));

                type GoalItem = (
                    String,
                    String,
                    String,
                    HashMap<String, OwnedValue>,
                    HashMap<String, OwnedValue>,
                );
                let (items, result_code): (Vec<GoalItem>, u32) =
                    goal_proxy.call("resolve", &(resolve_opts,)).await?;

                if result_code == 2 {
                    let problems: Vec<String> = goal_proxy
                        .call("get_transaction_problems_string", &())
                        .await
                        .unwrap_or_default();
                    let raw_structured: Vec<HashMap<String, OwnedValue>> = goal_proxy
                        .call("get_transaction_problems", &())
                        .await
                        .unwrap_or_default();
                    let structured_json: Vec<serde_json::Value> =
                        raw_structured.iter().map(dbus_map_to_json).collect();

                    // Secondary dry-run with `allow_erasing: true` ONLY when initial request did not allow erasing.
                    let dry_run_removals = if !req_clone.allow_erasing {
                        let mut dry_opts: HashMap<&str, Value<'_>> = HashMap::new();
                        dry_opts.insert("allow_erasing", Value::from(true));
                        dry_opts.insert("interactive", Value::from(false));
                        if let Ok((dry_items, dry_code)) = goal_proxy
                            .call::<_, _, (Vec<GoalItem>, u32)>("resolve", &(dry_opts,))
                            .await
                            && dry_code < 2
                        {
                            let removed: Vec<String> = dry_items
                                .iter()
                                .filter(|(_, action, _, _, _)| {
                                    let a = action.to_ascii_lowercase();
                                    a.contains("remove") || a.contains("replaced")
                                })
                                .filter_map(|(_, _, _, _, obj)| extract_string(obj, "name"))
                                .collect();
                            Some(removed)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let remediation = classify_solver_problems(
                        &problems,
                        &structured_json,
                        dry_run_removals.as_deref(),
                    );
                    return Ok(Err(PlanFailure {
                        summary: problems
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "dependency resolution failed".to_string()),
                        problems,
                        structured_problems: structured_json,
                        remediation: Box::new(remediation),
                    }));
                }

                let warnings: Vec<String> = if result_code == 1 {
                    goal_proxy
                        .call("get_transaction_problems_string", &())
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                let mut deltas = Vec::with_capacity(items.len());
                let mut total_download_bytes = 0u64;
                let mut net_install_bytes = 0i64;

                for (obj_type, action, reason, tx_attrs, obj) in items {
                    let name = extract_string(&obj, "name")
                        .or_else(|| extract_string(&obj, "groupid"))
                        .unwrap_or_default();
                    let arch = extract_string(&obj, "arch").unwrap_or_default();
                    let evr = extract_string(&obj, "evr").unwrap_or_else(|| {
                        let v = extract_string(&obj, "version").unwrap_or_default();
                        let r = extract_string(&obj, "release").unwrap_or_default();
                        if r.is_empty() { v } else { format!("{v}-{r}") }
                    });
                    let repo_id = extract_string(&obj, "repo_id").unwrap_or_default();
                    let from_repo_id = extract_string(&obj, "from_repo_id");
                    // Goal.resolve returns "package_size" (verified live F45 XML vs Rpm.list_fd "download_size"!).
                    let pkg_size = extract_u64(&obj, "package_size")
                        .or_else(|| extract_u64(&obj, "download_size"))
                        .unwrap_or(0);
                    let install_size = extract_u64(&obj, "install_size").unwrap_or(0);
                    let replaces = extract_string_list(&tx_attrs, "replaces");

                    let action_lower = action.to_ascii_lowercase();
                    if action_lower.contains("remove") || action_lower.contains("replaced") {
                        net_install_bytes -= install_size as i64;
                    } else {
                        total_download_bytes = total_download_bytes.saturating_add(pkg_size);
                        net_install_bytes += install_size as i64;
                    }

                    deltas.push(PackageDelta {
                        object_type: obj_type,
                        action,
                        name,
                        arch,
                        evr,
                        from_evr: None,
                        repo_id,
                        from_repo_id,
                        download_bytes: pkg_size,
                        install_bytes: install_size,
                        reason,
                        replaces,
                    });
                }

                Ok(Ok(ResolvedPlan {
                    backend_id: "dnf5".to_string(),
                    operation: req_clone.operation,
                    scope: req_clone.scope,
                    offline: req_clone.offline,
                    download_only: req_clone.download_only,
                    deltas,
                    total_download_bytes,
                    net_install_bytes,
                    warnings,
                    requires_reboot: req_clone.offline,
                    raw_result_code: result_code,
                }))
            })
            .await;

        match res {
            Ok(inner) => inner,
            Err(err) => Err(PlanFailure {
                summary: err.to_string(),
                problems: vec![err.to_string()],
                structured_problems: Vec::new(),
                remediation: Box::new(SolverRemediation::Unclassified {
                    problems: vec![err.to_string()],
                }),
            }),
        }
    }

    /// Start an `inotify` watcher on `/usr/lib/sysimage/rpm/` and `/usr/lib/sysimage/libdnf5/`
    /// catching both `.sqlite` and uncheckpointed `.sqlite-wal` writes from external CLI `dnf5`.
    pub fn watch_rpmdb_changes(
        &self,
    ) -> Result<(RecommendedWatcher, mpsc::UnboundedReceiver<PathBuf>)> {
        let dirs = [PathBuf::from(RPMDB_DIR), PathBuf::from(DNF5_HISTORY_DIR)];
        Self::watch_rpmdb_dirs(&dirs)
    }

    pub fn watch_rpmdb_dirs(
        dirs: &[PathBuf],
    ) -> Result<(RecommendedWatcher, mpsc::UnboundedReceiver<PathBuf>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                for p in event.paths {
                    let is_db_file = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".sqlite") || n.ends_with(".sqlite-wal"));
                    if is_db_file {
                        let _ = tx.send(p);
                    }
                }
            }
        })
        .context("failed to initialize inotify rpmdb watcher")?;

        for dir in dirs {
            if dir.is_dir() {
                watcher
                    .watch(dir, RecursiveMode::NonRecursive)
                    .with_context(|| format!("failed to watch {}", dir.display()))?;
            }
        }
        Ok((watcher, rx))
    }

    /// Non-destructive `fcntl(F_GETLK)` probe across DNF5 & RPM lock files, returning the exact
    /// blocking PID and `/proc/<pid>/cmdline` if held by another process.
    pub fn check_locks(&self) -> Vec<LockHolder> {
        let paths: Vec<PathBuf> = DNF5_LOCK_PATHS.iter().map(PathBuf::from).collect();
        Self::check_locks_on(&paths)
    }

    /// Testable lock prober over explicit lock paths.
    pub fn check_locks_on(paths: &[PathBuf]) -> Vec<LockHolder> {
        let mut holders = Vec::new();
        for path in paths {
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            let query = Flock::from(FlockType::WriteLock);
            if let Ok(Some(conflict)) = fcntl_getlk(&file, &query) {
                let pid = conflict.pid.map(|p| p.as_raw_nonzero().get()).unwrap_or(0);
                let cmdline = read_proc_cmdline(pid);
                let lock_type = match conflict.typ {
                    FlockType::ReadLock => "read".to_string(),
                    FlockType::WriteLock => "write".to_string(),
                    FlockType::Unlocked => "unlocked".to_string(),
                };
                holders.push(LockHolder {
                    path: path.clone(),
                    pid,
                    cmdline,
                    lock_type,
                });
            }
        }
        holders
    }

    /// Unprivileged `dnf5 needs-restarting --json` (and `-s --json`), properly handling
    /// Fedora 45 exit code `1` = reboot required and `0` = clean.
    pub async fn needs_restarting(&self) -> Result<NeedsRestartingStatus> {
        let output = tokio::process::Command::new("dnf5")
            .args(["needs-restarting", "--json"])
            .output()
            .await
            .context("failed to execute unprivileged `dnf5 needs-restarting --json`")?;

        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);

        let mut status = parse_needs_restarting_json(&stdout, exit_code)?;

        // Also query affected services unprivileged (`-s --json`) best-effort.
        if let Ok(svc_out) = tokio::process::Command::new("dnf5")
            .args(["needs-restarting", "-s", "--json"])
            .output()
            .await
        {
            let svc_stdout = String::from_utf8_lossy(&svc_out.stdout);
            status.services = parse_needs_restarting_services_json(&svc_stdout);
        }

        Ok(status)
    }
}

#[async_trait]
impl BackendBase for Dnf5Backend {
    fn id(&self) -> &'static str {
        "dnf5"
    }

    fn display_name(&self) -> &'static str {
        "Fedora RPM (DNF5)"
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::CATALOG_BROWSE
            | BackendCaps::INSTALL_REMOVE
            | BackendCaps::LIVE_UPDATES
            | BackendCaps::OFFLINE_UPDATES
            | BackendCaps::PHASE_CANCEL
            | BackendCaps::HISTORY_READ
            | BackendCaps::ROLLBACK_DOWNGRADE
            | BackendCaps::REPO_MANAGEMENT
            | BackendCaps::LOCAL_FILE_INSTALL
            | BackendCaps::SECURITY_ADVISORIES
    }

    fn health(&self) -> BackendHealth {
        self.breaker.health()
    }
}

#[async_trait]
impl CatalogBackend for Dnf5Backend {
    async fn list_repos(&self) -> Result<Vec<RepoDescriptor>> {
        match self.list_repos_dbus().await {
            Ok(repos) if !repos.is_empty() => Ok(repos),
            _ => Ok(Self::scan_repo_files()),
        }
    }

    async fn list_installed(&self) -> Result<Vec<PackageRecord>> {
        let opts = RpmListOptions {
            scope: "installed".to_string(),
            with_src: false,
            latest_limit: None,
            ..RpmListOptions::default()
        };
        let pkgs = self.list_available_and_installed_stream(opts).await?;
        Ok(pkgs
            .iter()
            .map(StreamedRpmPackage::to_package_record)
            .collect())
    }

    async fn list_updates(&self) -> Result<Vec<UpdateItem>> {
        self.list_upgrades().await
    }

    async fn list_advisories(&self) -> Result<Vec<AdvisoryRecord>> {
        self.list_advisories_filtered("available").await
    }
}

#[async_trait]
impl TransactionBackend for Dnf5Backend {
    async fn plan(&self, req: &TxRequest) -> std::result::Result<ResolvedPlan, PlanFailure> {
        self.plan_goal(req).await
    }

    async fn execute(
        &self,
        plan: &ResolvedPlan,
        progress_tx: mpsc::Sender<TxProgress>,
        prompt_tx: mpsc::Sender<TxPrompt>,
        cancel: CancellationToken,
    ) -> Result<TxOutcome> {
        let targets: Vec<String> = plan
            .deltas
            .iter()
            .filter(|d| !d.name.is_empty())
            .map(|d| d.name.clone())
            .collect();
        let req = TxRequest {
            targets,
            operation: plan.operation,
            scope: plan.scope,
            allow_erasing: false,
            install_weak_deps: None,
            clean_requirements_on_remove: None,
            offline: plan.offline,
            download_only: plan.download_only,
            repo_ids: Vec::new(),
            skip_broken: false,
            skip_unavailable: false,
        };

        self.with_session(OpenSessionOptions::default(), |session| async move {
            let prompt_tx_clone = prompt_tx.clone();
            let key_guard =
                Self::spawn_key_import_handler(&session, Duration::from_secs(20), move |key_req| {
                    let tx = prompt_tx_clone.clone();
                    async move {
                        let mut meta = BTreeMap::new();
                        meta.insert("key_id".to_string(), key_req.key_id);
                        meta.insert("fingerprint".to_string(), key_req.key_fingerprint);
                        meta.insert("key_url".to_string(), key_req.key_url);
                        let _ = tx
                            .send(TxPrompt {
                                prompt_kind: "gpg_key".to_string(),
                                title: "Verify Repository GPG Key".to_string(),
                                detail: key_req.user_ids.join(", "),
                                metadata: meta,
                            })
                            .await;
                        // Fail-closed until interactive caller explicitly confirms via dedicated channel.
                        Ok(false)
                    }
                })
                .await?;

            let rpm_proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_RPM,
            )
            .await?;
            let goal_proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_GOAL,
            )
            .await?;

            queue_rpm_goal(&rpm_proxy, &req).await?;

            let mut resolve_opts: HashMap<&str, Value<'_>> = HashMap::new();
            resolve_opts.insert("allow_erasing", Value::from(req.allow_erasing));
            resolve_opts.insert("interactive", Value::from(true));

            type GoalItem = (
                String,
                String,
                String,
                HashMap<String, OwnedValue>,
                HashMap<String, OwnedValue>,
            );
            let (items, result_code): (Vec<GoalItem>, u32) =
                goal_proxy.call("resolve", &(resolve_opts,)).await?;
            if result_code == 2 {
                key_guard.abort();
                return Err(anyhow!("dnf5 Goal.resolve failed before execution"));
            }

            let _ = progress_tx
                .send(TxProgress {
                    phase: "downloading".to_string(),
                    message: format!("Running dnf5 transaction ({} items)", items.len()),
                    cancellable: true,
                    progress_pct: 5.0,
                    bytes_done: 0,
                    bytes_total: plan.total_download_bytes,
                    item_name: None,
                })
                .await;

            // Watch cancellation token during download phase; call Goal.cancel if canceled.
            let mut tx_opts: HashMap<&str, Value<'_>> = HashMap::new();
            tx_opts.insert("interactive", Value::from(true));
            tx_opts.insert("offline", Value::from(plan.offline));
            tx_opts.insert("downloadonly", Value::from(plan.download_only));
            tx_opts.insert("comment", Value::from("boreal transaction"));

            let tx_args = (tx_opts,);
            let do_tx_fut = goal_proxy.call::<_, _, ()>("do_transaction", &tx_args);
            tokio::select! {
                res = do_tx_fut => {
                    key_guard.abort();
                    res.context("org.rpm.dnf.v0.Goal.do_transaction failed")?;
                }
                _ = cancel.cancelled() => {
                    let _: zbus::Result<(bool, String)> = goal_proxy.call("cancel", &()).await;
                    key_guard.abort();
                    return Err(anyhow!("dnf5 transaction canceled by caller"));
                }
            }

            let _ = progress_tx
                .send(TxProgress {
                    phase: if plan.offline {
                        "staged_reboot".to_string()
                    } else {
                        "committed".to_string()
                    },
                    message: "dnf5 transaction complete".to_string(),
                    cancellable: false,
                    progress_pct: 100.0,
                    bytes_done: plan.total_download_bytes,
                    bytes_total: plan.total_download_bytes,
                    item_name: None,
                })
                .await;

            Ok(TxOutcome {
                backend_id: "dnf5".to_string(),
                operation: plan.operation,
                staged_for_reboot: plan.offline,
                reboot_recommended: plan.offline,
                summary: format!("Processed {} RPM item(s)", items.len()),
                affected_items: items.len(),
            })
        })
        .await
    }

    async fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        self.list_history_entries(limit).await
    }

    async fn plan_undo(&self, history_id: u64) -> Result<UndoPlan> {
        let output = tokio::process::Command::new("dnf5")
            .args([
                "history",
                "undo",
                "--assumeno",
                "--",
                &history_id.to_string(),
            ])
            .output()
            .await
            .context("failed to run read-only `dnf5 history undo --assumeno`")?;

        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(classify_undo_dry_run(history_id, &combined))
    }
}

async fn queue_rpm_goal(rpm_proxy: &zbus::Proxy<'_>, req: &TxRequest) -> Result<()> {
    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
    opts.insert("interactive", Value::from(false));
    if !req.repo_ids.is_empty() {
        opts.insert("repo_ids", Value::from(req.repo_ids.clone()));
    }
    match req.operation {
        TxOperation::Install => {
            opts.insert("skip_broken", Value::from(req.skip_broken));
            opts.insert("skip_unavailable", Value::from(req.skip_unavailable));
            rpm_proxy
                .call::<_, _, ()>("install", &(req.targets.clone(), opts))
                .await?;
        }
        TxOperation::Upgrade | TxOperation::OfflineUpgrade => {
            rpm_proxy
                .call::<_, _, ()>("upgrade", &(req.targets.clone(), opts))
                .await?;
        }
        TxOperation::Remove => {
            rpm_proxy
                .call::<_, _, ()>("remove", &(req.targets.clone(), opts))
                .await?;
        }
        TxOperation::Downgrade => {
            rpm_proxy
                .call::<_, _, ()>("downgrade", &(req.targets.clone(), opts))
                .await?;
        }
        TxOperation::Reinstall => {
            rpm_proxy
                .call::<_, _, ()>("reinstall", &(req.targets.clone(), opts))
                .await?;
        }
        TxOperation::DistroSync => {
            rpm_proxy
                .call::<_, _, ()>("distro_sync", &(req.targets.clone(), opts))
                .await?;
        }
    }
    Ok(())
}

/// Generic, Fedora-Legal-compliant `libdnf5` solver problem classifier.
///
/// Inspects `Goal.get_transaction_problems` & human strings dynamically with ZERO
/// hardcoded third-party repository or patent-encumbered package swap names.
pub fn classify_solver_problems(
    problems: &[String],
    structured: &[serde_json::Value],
    dry_run_removals: Option<&[String]>,
) -> SolverRemediation {
    let joined = problems.join("\n");
    let lower = joined.to_ascii_lowercase();

    // 1. Protected package refusal
    if lower.contains("protected package") || lower.contains("running kernel") {
        let mut protected = Vec::new();
        for p in PROTECTED_PACKAGES {
            if lower.contains(p) {
                protected.push((*p).to_string());
            }
        }
        return SolverRemediation::ProtectedPackageBlocked {
            packages: protected,
            summary: "Transaction blocked because it would remove a protected core system package."
                .to_string(),
        };
    }

    // 2. Signature or GPG key required
    if lower.contains("gpg") || lower.contains("signature") || lower.contains("public key") {
        return SolverRemediation::SignatureOrKeyRequired {
            details: problems.to_vec(),
            summary: "Repository or package OpenPGP signature verification is required."
                .to_string(),
        };
    }

    // 3. File conflict
    if lower.contains("conflicts with file from package") || lower.contains("file conflict") {
        let paths: Vec<String> = problems
            .iter()
            .filter_map(|line| {
                line.split_whitespace()
                    .find(|tok| tok.starts_with('/'))
                    .map(str::to_string)
            })
            .collect();
        return SolverRemediation::FileConflict {
            paths,
            summary: "Two packages own conflicting filesystem paths.".to_string(),
        };
    }

    // 4. Repository metadata / mirror / 404 failures blocking unrelated transactions
    if lower.contains("failed to download metadata")
        || lower.contains("status code: 404")
        || lower.contains("cannot download repomd")
        || lower.contains("repodata")
    {
        let mut repos = BTreeSet::new();
        for line in problems {
            if let Some(idx) = line.find("repo '") {
                let tail = &line[idx + 6..];
                if let Some(end) = tail.find('\'') {
                    repos.insert(tail[..end].to_string());
                }
            }
        }
        return SolverRemediation::SkipBrokenOrDisableRepo {
            failing_repos: repos.into_iter().collect(),
            summary: "One or more repositories failed to refresh metadata and may be temporarily disabled."
                .to_string(),
        };
    }

    // 5. Dynamic Conflicts / Obsoletes swap detection (generic — never hardcoded brand swaps!)
    let is_conflict_or_obsolete = lower.contains("conflicts with")
        || lower.contains("conflict")
        || lower.contains("obsoletes")
        || lower.contains("allow_erasing")
        || lower.contains("allowerasing")
        || structured
            .iter()
            .any(|v| v.get("solver_problems").is_some_and(|sp| !sp.is_null()));

    if let Some(removals) = dry_run_removals {
        let blocked_protected: Vec<String> = removals
            .iter()
            .filter(|pkg| {
                PROTECTED_PACKAGES
                    .iter()
                    .any(|p| pkg.eq_ignore_ascii_case(p))
            })
            .cloned()
            .collect();

        if !blocked_protected.is_empty() {
            return SolverRemediation::ProtectedPackageBlocked {
                packages: blocked_protected,
                summary: "Secondary dry-run would erase protected system or desktop packages; swap blocked."
                    .to_string(),
            };
        }

        if is_conflict_or_obsolete && !removals.is_empty() {
            let incoming: Vec<String> = structured
                .iter()
                .filter_map(|v| v.get("spec").and_then(|s| s.as_str()).map(str::to_string))
                .collect();
            return SolverRemediation::SafePackageSwap {
                incoming,
                would_remove: removals.to_vec(),
                dry_run_verified: true,
                blocked_by_protected: false,
                summary: format!(
                    "Conflicting provider swap verified by dry-run; would replace {} installed package(s).",
                    removals.len()
                ),
            };
        }

        if !removals.is_empty() {
            return SolverRemediation::ApproveAllowErasing {
                would_remove: removals.to_vec(),
                summary: format!(
                    "Resolving requires removing {} installed package(s) with explicit approval.",
                    removals.len()
                ),
            };
        }
    } else if is_conflict_or_obsolete {
        return SolverRemediation::ApproveAllowErasing {
            would_remove: Vec::new(),
            summary:
                "Package conflict detected; retry preview with allow_erasing to inspect removals."
                    .to_string(),
        };
    }

    SolverRemediation::Unclassified {
        problems: problems.to_vec(),
    }
}

/// Classify dry-run output of `dnf5 history undo --assumeno` into an honest `UndoPlan`.
pub fn classify_undo_dry_run(history_id: u64, output: &str) -> UndoPlan {
    let lower = output.to_ascii_lowercase();
    let mut blocked_protected = Vec::new();
    for p in PROTECTED_PACKAGES {
        if lower.contains("protected package") && lower.contains(p) {
            blocked_protected.push((*p).to_string());
        }
    }

    if !blocked_protected.is_empty() || lower.contains("protected package") {
        return UndoPlan {
            history_id,
            feasibility: UndoFeasibility::BlockedProtectedPackage,
            summary: "Undo blocked because it would remove a protected system package.".to_string(),
            would_install: Vec::new(),
            would_remove: Vec::new(),
            unavailable_packages: Vec::new(),
            blocked_protected,
            recommended_flags: Vec::new(),
        };
    }

    if lower.contains("no match for argument")
        || lower.contains("cannot find rpm")
        || lower.contains("not available")
        || lower.contains("skip-unavailable")
    {
        return UndoPlan {
            history_id,
            feasibility: UndoFeasibility::UnavailablePrunedFromRepo,
            summary: "Some older package EVRs were pruned from rolling Fedora repositories."
                .to_string(),
            would_install: Vec::new(),
            would_remove: Vec::new(),
            unavailable_packages: Vec::new(),
            blocked_protected: Vec::new(),
            recommended_flags: vec![
                "--skip-unavailable".to_string(),
                "--ignore-extras".to_string(),
            ],
        };
    }

    if lower.contains("removing:") {
        return UndoPlan {
            history_id,
            feasibility: UndoFeasibility::FeasibleWithRemovals,
            summary: "Undo is feasible and will remove packages installed in that transaction."
                .to_string(),
            would_install: Vec::new(),
            would_remove: Vec::new(),
            unavailable_packages: Vec::new(),
            blocked_protected: Vec::new(),
            recommended_flags: vec!["--ignore-extras".to_string()],
        };
    }

    UndoPlan {
        history_id,
        feasibility: UndoFeasibility::FeasibleClean,
        summary: "Undo dry-run succeeded cleanly.".to_string(),
        would_install: Vec::new(),
        would_remove: Vec::new(),
        unavailable_packages: Vec::new(),
        blocked_protected: Vec::new(),
        recommended_flags: Vec::new(),
    }
}

/// Drain the non-blocking NDJSON pipe returned by `Rpm.list_fd` with a per-read stall watchdog.
async fn drain_ndjson_pipe(
    read_fd: OwnedFd,
    stall_timeout: Duration,
) -> Result<Vec<StreamedRpmPackage>> {
    // SAFETY: `NonBlockingPipe(read_fd)` owns the valid pipe read descriptor for the entire
    // lifetime of the `AsyncFd` and always returns that same raw fd from `as_raw_fd()`.
    let async_fd = unsafe {
        AsyncFd::register_with_interest(NonBlockingPipe(read_fd), tokio::io::Interest::READABLE)
    }
    .map_err(|e| anyhow!("failed to register Rpm.list_fd read pipe with Tokio AsyncFd: {e}"))?;

    let mut packages = Vec::new();
    let mut line_buf = Vec::<u8>::with_capacity(64 * 1024);
    let mut chunk = vec![0u8; 64 * 1024];

    loop {
        let mut guard = tokio::time::timeout(stall_timeout, async_fd.readable())
            .await
            .map_err(|_| {
                anyhow!(
                    "Rpm.list_fd pipe stalled for >{}s without data",
                    stall_timeout.as_secs()
                )
            })?
            .context("AsyncFd::readable failed on Rpm.list_fd pipe")?;

        match guard.try_io(|inner| {
            rustix::io::read(&inner.get_ref().0, &mut chunk)
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
        }) {
            Ok(Ok(0)) => break, // EOF
            Ok(Ok(n)) => {
                line_buf.extend_from_slice(&chunk[..n]);
                drain_complete_ndjson_lines(&mut line_buf, &mut packages);
            }
            Ok(Err(err)) => {
                return Err(err).context("read failed on Rpm.list_fd pipe");
            }
            Err(_would_block) => continue,
        }
    }

    // Flush any final non-newline-terminated JSON object
    if !line_buf.is_empty()
        && let Ok(text) = std::str::from_utf8(&line_buf)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && let Some(pkg) = parse_streamed_rpm_json(trimmed)
        {
            packages.push(pkg);
        }
    }

    Ok(packages)
}

fn drain_complete_ndjson_lines(buf: &mut Vec<u8>, out: &mut Vec<StreamedRpmPackage>) {
    let mut start = 0usize;
    while let Some(rel_nl) = buf[start..].iter().position(|&b| b == b'\n') {
        let end = start + rel_nl;
        if let Ok(line) = std::str::from_utf8(&buf[start..end]) {
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && let Some(pkg) = parse_streamed_rpm_json(trimmed)
            {
                out.push(pkg);
            }
        }
        start = end + 1;
    }
    if start > 0 {
        buf.drain(..start);
    }
}

/// Parse one NDJSON object from `Rpm.list_fd`, extracting `/usr/bin/*` and `/usr/sbin/*` binaries.
pub fn parse_streamed_rpm_json(line: &str) -> Option<StreamedRpmPackage> {
    let val: serde_json::Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let name = obj.get("name")?.as_str()?.to_string();
    if name.is_empty() {
        return None;
    }

    let epoch = json_to_string(obj.get("epoch")).unwrap_or_default();
    let version = json_to_string(obj.get("version")).unwrap_or_default();
    let release = json_to_string(obj.get("release")).unwrap_or_default();
    let evr = json_to_string(obj.get("evr")).unwrap_or_default();
    let arch = json_to_string(obj.get("arch")).unwrap_or_default();
    let repo_id = json_to_string(obj.get("repo_id")).unwrap_or_default();
    let from_repo_id = json_to_string(obj.get("from_repo_id")).filter(|s| !s.is_empty());
    let is_installed = obj
        .get("is_installed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let download_size = obj
        .get("download_size")
        .or_else(|| obj.get("package_size"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let install_size = obj
        .get("install_size")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let summary = json_to_string(obj.get("summary")).unwrap_or_default();
    let url = json_to_string(obj.get("url")).filter(|s| !s.is_empty());
    let license = json_to_string(obj.get("license")).filter(|s| !s.is_empty());
    let source_rpm = json_to_string(obj.get("sourcerpm")).filter(|s| !s.is_empty());
    let reason = json_to_string(obj.get("reason")).unwrap_or_else(|| "unknown".to_string());
    let build_time = obj.get("buildtime").and_then(|v| v.as_i64()).unwrap_or(0);
    let install_time = obj
        .get("install_time")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    let mut binary_paths = Vec::new();
    let mut binary_names = Vec::new();
    let mut provides_shared_libs = false;

    if let Some(files) = obj.get("files").and_then(|v| v.as_array()) {
        for f in files {
            let Some(p) = f.as_str() else {
                continue;
            };
            if let Some(bin) = extract_primary_binary_name(p) {
                binary_paths.push(p.to_string());
                binary_names.push(bin.to_string());
            }
            if is_shared_library_path(p) {
                provides_shared_libs = true;
            }
        }
    }

    Some(StreamedRpmPackage {
        name,
        epoch,
        version,
        release,
        evr,
        arch,
        repo_id,
        from_repo_id,
        is_installed,
        download_size,
        install_size,
        summary,
        url,
        license,
        source_rpm,
        reason,
        build_time,
        install_time,
        binary_paths,
        binary_names,
        provides_shared_libs,
    })
}

/// Extract binary basename strictly from `/usr/bin/<name>` or `/usr/sbin/<name>`.
pub fn extract_primary_binary_name(path: &str) -> Option<&str> {
    let rest = path
        .strip_prefix("/usr/bin/")
        .or_else(|| path.strip_prefix("/usr/sbin/"))?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(rest)
}

fn is_shared_library_path(path: &str) -> bool {
    (path.starts_with("/usr/lib64/") || path.starts_with("/usr/lib/"))
        && path.contains("/lib")
        && path.contains(".so")
}

/// Parse `dnf5 needs-restarting --json` stdout + exit code (`1` = reboot required, `0` = clean).
pub fn parse_needs_restarting_json(stdout: &str, exit_code: i32) -> Result<NeedsRestartingStatus> {
    let trimmed = stdout.trim();
    let json_slice = trimmed.find('[').map(|i| &trimmed[i..]).unwrap_or(trimmed);

    let mut reboot_required = exit_code == 1;
    let mut packages = Vec::new();
    let mut documentation = None;

    if !json_slice.is_empty()
        && let Ok(serde_json::Value::Array(items)) =
            serde_json::from_str::<serde_json::Value>(json_slice)
    {
        for item in items {
            if item.get("type").and_then(|v| v.as_str()) == Some("reboot") {
                if let Some(rr) = item.get("reboot_required").and_then(|v| v.as_bool()) {
                    reboot_required = rr || exit_code == 1;
                }
                if let Some(pkgs) = item.get("packages").and_then(|v| v.as_array()) {
                    for p in pkgs {
                        if let Some(s) = p.as_str() {
                            packages.push(s.to_string());
                        }
                    }
                }
                if let Some(doc) = item.get("documentation").and_then(|v| v.as_str()) {
                    documentation = Some(doc.to_string());
                }
            }
        }
    }

    Ok(NeedsRestartingStatus {
        reboot_required,
        exit_code,
        packages,
        services: Vec::new(),
        documentation,
    })
}

fn parse_needs_restarting_services_json(stdout: &str) -> Vec<String> {
    let trimmed = stdout.trim();
    let Some(start) = trimmed.find('[') else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(items)) =
        serde_json::from_str::<serde_json::Value>(&trimmed[start..])
    else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            if item.get("type").and_then(|v| v.as_str()) == Some("unit") {
                item.get("unit")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            } else {
                None
            }
        })
        .collect()
}

fn read_proc_cmdline(pid: i32) -> String {
    if pid <= 0 {
        return String::new();
    }
    let path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = std::fs::read(&path) else {
        return String::new();
    };
    bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_ini_bool(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn is_official_fedora_repo(repo_id: &str, gpgkey: &[String]) -> bool {
    let id = repo_id.to_ascii_lowercase();
    let official_id = matches!(
        id.as_str(),
        "fedora"
            | "updates"
            | "updates-testing"
            | "fedora-cisco-openh264"
            | "fedora-modular"
            | "updates-modular"
            | "rawhide"
    );
    if official_id {
        return true;
    }
    gpgkey.iter().any(|k| {
        k.contains("/usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-")
            || k.contains("/etc/pki/rpm-gpg/RPM-GPG-KEY-fedora-")
    })
}

fn classify_rpm_repo_trust(repo_id: &str, is_official: bool, gpgcheck: Option<bool>) -> TrustTier {
    if is_official && gpgcheck != Some(false) {
        return TrustTier::Tier1OfficialOrVerifiedFoss;
    }
    let id = repo_id.to_ascii_lowercase();
    if id.starts_with("copr:") || id.contains("copr.fedorainfracloud.org") {
        return TrustTier::Tier4UnreviewedThirdParty;
    }
    if gpgcheck == Some(false) {
        return TrustTier::Tier5UnverifiedLocal;
    }
    TrustTier::Tier3CommunityPackaged
}

fn list_gpg_keys_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut keys: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("RPM-GPG-KEY-"))
        })
        .collect();
    keys.sort();
    keys
}

fn json_to_string(val: Option<&serde_json::Value>) -> Option<String> {
    match val? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn extract_string(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let val = map.get(key)?;
    match &**val {
        Value::Str(s) => Some(s.to_string()),
        Value::U8(n) => Some(n.to_string()),
        Value::U16(n) => Some(n.to_string()),
        Value::U32(n) => Some(n.to_string()),
        Value::U64(n) => Some(n.to_string()),
        Value::I32(n) => Some(n.to_string()),
        Value::I64(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_bool(map: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    let val = map.get(key)?;
    match &**val {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

fn extract_u64(map: &HashMap<String, OwnedValue>, key: &str) -> Option<u64> {
    let val = map.get(key)?;
    match &**val {
        Value::U64(n) => Some(*n),
        Value::U32(n) => Some(*n as u64),
        Value::U16(n) => Some(*n as u64),
        Value::U8(n) => Some(*n as u64),
        Value::I64(n) if *n >= 0 => Some(*n as u64),
        Value::I32(n) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn extract_i64(map: &HashMap<String, OwnedValue>, key: &str) -> Option<i64> {
    let val = map.get(key)?;
    match &**val {
        Value::I64(n) => Some(*n),
        Value::I32(n) => Some(*n as i64),
        Value::U64(n) => Some(*n as i64),
        Value::U32(n) => Some(*n as i64),
        _ => None,
    }
}

fn extract_string_list(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    let Some(val) = map.get(key) else {
        return Vec::new();
    };
    let Value::Array(arr) = &**val else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| match v {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
        .collect()
}

fn owned_value_to_string(val: &OwnedValue) -> String {
    match &**val {
        Value::Str(s) => s.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::U8(n) => n.to_string(),
        Value::U16(n) => n.to_string(),
        Value::U32(n) => n.to_string(),
        Value::U64(n) => n.to_string(),
        Value::I16(n) => n.to_string(),
        Value::I32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::F64(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

fn dbus_value_to_json(val: &Value<'_>) -> serde_json::Value {
    match val {
        Value::Str(s) => serde_json::Value::String(s.to_string()),
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::U8(n) => serde_json::Value::from(*n),
        Value::U16(n) => serde_json::Value::from(*n),
        Value::U32(n) => serde_json::Value::from(*n),
        Value::U64(n) => serde_json::Value::from(*n),
        Value::I16(n) => serde_json::Value::from(*n),
        Value::I32(n) => serde_json::Value::from(*n),
        Value::I64(n) => serde_json::Value::from(*n),
        Value::F64(n) => serde_json::Value::from(*n),
        Value::Array(arr) => serde_json::Value::Array(arr.iter().map(dbus_value_to_json).collect()),
        Value::Dict(dict) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in dict.iter() {
                let ks = match k {
                    Value::Str(s) => s.to_string(),
                    other => format!("{other:?}"),
                };
                obj.insert(ks, dbus_value_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        Value::Value(inner) => dbus_value_to_json(inner),
        other => serde_json::Value::String(format!("{other:?}")),
    }
}

fn dbus_map_to_json(map: &HashMap<String, OwnedValue>) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    for (k, v) in map {
        obj.insert(k.clone(), dbus_value_to_json(v));
    }
    serde_json::Value::Object(obj)
}

fn parse_advisory_references(
    val: Option<&OwnedValue>,
) -> (Vec<String>, Vec<String>, Option<String>) {
    let mut cves = Vec::new();
    let mut bzs = Vec::new();
    let mut bodhi_url = None;
    let Some(v) = val else {
        return (cves, bzs, bodhi_url);
    };
    let Value::Array(arr) = &**v else {
        return (cves, bzs, bodhi_url);
    };
    for elem in arr.iter() {
        // dnf5daemon encodes references as `(s, s, s, s)` or `as` `[id, type, title, url]`
        match elem {
            Value::Array(parts) => {
                let strs: Vec<String> = parts
                    .iter()
                    .filter_map(|p| match p {
                        Value::Str(s) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect();
                classify_reference_tuple(&strs, &mut cves, &mut bzs, &mut bodhi_url);
            }
            Value::Structure(st) => {
                let strs: Vec<String> = st
                    .fields()
                    .iter()
                    .filter_map(|p| match p {
                        Value::Str(s) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect();
                classify_reference_tuple(&strs, &mut cves, &mut bzs, &mut bodhi_url);
            }
            _ => {}
        }
    }
    (cves, bzs, bodhi_url)
}

fn classify_reference_tuple(
    strs: &[String],
    cves: &mut Vec<String>,
    bzs: &mut Vec<String>,
    bodhi_url: &mut Option<String>,
) {
    if strs.len() < 2 {
        return;
    }
    let id = &strs[0];
    let rtype = strs[1].to_ascii_lowercase();
    let url = strs.get(3).or_else(|| strs.get(2));
    if rtype == "cve" || id.starts_with("CVE-") {
        cves.push(id.clone());
    } else if rtype == "bugzilla" {
        bzs.push(id.clone());
    } else if let Some(u) = url
        && u.contains("bodhi.fedoraproject.org")
    {
        *bodhi_url = Some(u.clone());
    }
}

fn parse_advisory_collections(val: Option<&OwnedValue>) -> Vec<AdvisoryPackage> {
    let mut pkgs = Vec::new();
    let Some(v) = val else {
        return pkgs;
    };
    let Value::Array(collections) = &**v else {
        return pkgs;
    };
    for coll in collections.iter() {
        let Value::Dict(dict) = coll else {
            continue;
        };
        for (k, cv) in dict.iter() {
            let Value::Str(ks) = k else {
                continue;
            };
            if ks.as_str() != "packages" {
                continue;
            }
            let inner = match cv {
                Value::Value(v) => &**v,
                other => other,
            };
            let Value::Array(pkg_arr) = inner else {
                continue;
            };
            for pval in pkg_arr.iter() {
                if let Value::Dict(pdict) = pval {
                    let mut name = String::new();
                    let mut arch = String::new();
                    let mut evr = String::new();
                    let mut applicability = String::new();
                    for (pk, pv) in pdict.iter() {
                        let Value::Str(pks) = pk else { continue };
                        let pvv = match pv {
                            Value::Value(inner_v) => &**inner_v,
                            other => other,
                        };
                        if let Value::Str(s) = pvv {
                            match pks.as_str() {
                                "name" => name = s.to_string(),
                                "arch" => arch = s.to_string(),
                                "evr" => evr = s.to_string(),
                                "applicability" => applicability = s.to_string(),
                                _ => {}
                            }
                        }
                    }
                    if !name.is_empty() {
                        pkgs.push(AdvisoryPackage {
                            pkg_name: name,
                            arch,
                            fixed_evr: evr,
                            affects_installed: applicability == "available"
                                || applicability == "updates",
                        });
                    }
                }
            }
        }
    }
    pkgs
}

fn parse_history_bucket(
    val: &OwnedValue,
    default_action: &str,
    out: &mut Vec<HistoryPackageChange>,
) {
    let Value::Array(arr) = &**val else {
        return;
    };
    for item in arr.iter() {
        let Value::Dict(dict) = item else {
            continue;
        };
        let mut name = String::new();
        let mut arch = String::new();
        let mut evr = String::new();
        let mut original_evr = None;
        let mut repo_id = None;
        let mut action = default_action.to_string();
        let mut reason = None;

        for (k, v) in dict.iter() {
            let Value::Str(ks) = k else { continue };
            let vv = match v {
                Value::Value(inner) => &**inner,
                other => other,
            };
            if let Value::Str(s) = vv {
                match ks.as_str() {
                    "name" => name = s.to_string(),
                    "arch" => arch = s.to_string(),
                    "evr" => evr = s.to_string(),
                    "original_evr" => original_evr = Some(s.to_string()),
                    "repo_id" => repo_id = Some(s.to_string()),
                    "action" if !s.is_empty() => action = s.to_string(),
                    "reason" => reason = Some(s.to_string()),
                    _ => {}
                }
            }
        }
        if !name.is_empty() {
            out.push(HistoryPackageChange {
                action,
                name,
                arch,
                evr,
                original_evr,
                repo_id,
                reason,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_config_enum_has_exact_17_safe_keys() {
        assert_eq!(SafeDnfConfigKey::ALL.len(), 17);
        let keys: BTreeSet<&str> = SafeDnfConfigKey::ALL.iter().map(|k| k.as_key()).collect();
        assert_eq!(keys.len(), 17);
        assert!(keys.contains("install_weak_deps"));
        assert!(keys.contains("clean_requirements_on_remove"));
        assert!(!keys.contains("optional_metadata_types"));
    }

    #[test]
    fn introspect_parser_distinguishes_clean_with_options_and_clean() {
        let compiled_f45_xml = r#"
        <node>
          <interface name="org.rpm.dnf.v0.Offline">
            <method name="clean">
              <arg name="success" type="b" direction="out"/>
              <arg name="error_msg" type="s" direction="out"/>
            </method>
            <method name="clean_with_options">
              <arg name="options" type="a{sv}" direction="in"/>
              <arg name="success" type="b" direction="out"/>
              <arg name="error_msg" type="s" direction="out"/>
            </method>
          </interface>
        </node>"#;
        assert_eq!(
            parse_offline_clean_introspection(compiled_f45_xml),
            OfflineCleanSignature::CleanWithOptionsTakesDict
        );

        let buggy_xml = r#"
        <node>
          <interface name="org.rpm.dnf.v0.Offline">
            <method name="clean_with_options">
              <arg name="success" type="b" direction="out"/>
              <arg name="error_msg" type="s" direction="out"/>
            </method>
            <method name="clean">
              <arg name="options" type="a{sv}" direction="in"/>
              <arg name="success" type="b" direction="out"/>
              <arg name="error_msg" type="s" direction="out"/>
            </method>
          </interface>
        </node>"#;
        assert_eq!(
            parse_offline_clean_introspection(buggy_xml),
            OfflineCleanSignature::CleanTakesDict
        );
    }

    #[test]
    fn extracts_usr_bin_and_sbin_binaries_and_shared_libs() {
        let line = r#"{"name":"ripgrep","epoch":"0","version":"14.1.1","release":"2.fc45","evr":"14.1.1-2.fc45","arch":"x86_64","repo_id":"fedora","is_installed":true,"download_size":1500000,"install_size":4200000,"summary":"Line oriented search tool","files":["/usr/bin/rg","/usr/share/doc/ripgrep/README.md","/usr/sbin/rg-helper"]}"#;
        let pkg = parse_streamed_rpm_json(line).unwrap();
        assert_eq!(pkg.name, "ripgrep");
        assert_eq!(pkg.binary_names, vec!["rg", "rg-helper"]);
        assert_eq!(pkg.binary_paths, vec!["/usr/bin/rg", "/usr/sbin/rg-helper"]);
        assert!(!pkg.provides_shared_libs);
    }

    #[test]
    fn generic_solver_classifier_blocks_protected_and_detects_safe_swap() {
        let problems = vec!["package foo conflicts with bar provided by bar-1.0".to_string()];
        let safe = classify_solver_problems(&problems, &[], Some(&["bar".to_string()]));
        assert!(matches!(
            safe,
            SolverRemediation::SafePackageSwap {
                dry_run_verified: true,
                blocked_by_protected: false,
                ..
            }
        ));

        let blocked = classify_solver_problems(&problems, &[], Some(&["systemd".to_string()]));
        assert!(matches!(
            blocked,
            SolverRemediation::ProtectedPackageBlocked { .. }
        ));
    }

    #[test]
    fn needs_restarting_parses_exit_code_1_and_0() {
        let sample = r#"[{"type":"reboot","reboot_required":true,"packages":["systemd","kwin"]}]"#;
        let status = parse_needs_restarting_json(sample, 1).unwrap();
        assert!(status.reboot_required);
        assert_eq!(status.exit_code, 1);
        assert_eq!(status.packages, vec!["systemd", "kwin"]);

        let clean = parse_needs_restarting_json("[]", 0).unwrap();
        assert!(!clean.reboot_required);
        assert_eq!(clean.exit_code, 0);
    }
}
