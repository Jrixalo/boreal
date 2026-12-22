// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `dev.boreal.Helper1` System D-Bus service, async job objects, repo & RPM staging,
//! and exit-on-idle lifecycle tracker.

use crate::exec::{
    CommandRunner, CommandSpec, DnfHistoryUndoOptions, ExecOutput, JobLane, build_bootc_rollback,
    build_bootc_status, build_bootc_switch, build_bootc_upgrade, build_dnf_copr_set,
    build_dnf_history_rollback_execute, build_dnf_history_rollback_plan,
    build_dnf_history_undo_execute, build_dnf_history_undo_plan, build_sysext_refresh,
    check_protected_packages_in_output, classify_undo_plan,
};
use crate::polkit::{HelperAction, PolkitError, check_authorization};
use crate::validate::{
    DEFAULT_MAX_RPM_BYTES, MAX_REPO_INI_BYTES, ValidationError, repo_filename_for_slug,
    validate_and_sanitize_repo_ini, validate_repo_id, validate_rpm_fd_and_stage,
};
use boreal_core::paths::{DNF5_REPOS_DIRS, HELPER_BUS_PATH, HELPER_RPM_STAGE_DIR};
use ini::{Ini, ParseOption};
use rustix::fs::{FileType, Mode, fchmod, fstat};
use rustix::io::pread as rustix_pread;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{Notify, OwnedSemaphorePermit};
use tracing::{info, warn};
use uuid::Uuid;
use zbus::fdo::Error as FdoError;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue};

/// Default directory where `DnfRepoAddFromFd` writes `boreal-<slug>.repo`.
pub const DEFAULT_REPO_WRITE_DIR: &str = "/etc/yum.repos.d";

/// Staged RPM expiration TTL (10 minutes).
pub const STAGED_RPM_TTL: Duration = Duration::from_secs(10 * 60);

/// Tracks in-flight RPCs & background jobs so `boreal-helper` exits cleanly after idle timeout.
#[derive(Debug)]
pub struct IdleTracker {
    active_ops: AtomicUsize,
    last_activity: Mutex<Instant>,
    notify: Notify,
    idle_timeout: Duration,
}

impl IdleTracker {
    pub fn new(idle_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            active_ops: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
            notify: Notify::new(),
            idle_timeout,
        })
    }

    pub fn active_count(&self) -> usize {
        self.active_ops.load(Ordering::Acquire)
    }

    pub fn enter(self: &Arc<Self>) -> ActivityGuard {
        self.active_ops.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut ts) = self.last_activity.lock() {
            *ts = Instant::now();
        }
        self.notify.notify_waiters();
        ActivityGuard {
            tracker: Arc::clone(self),
        }
    }

    /// Resolves once `active_ops == 0` continuously for `idle_timeout`.
    /// If `idle_timeout` is zero, waits indefinitely (disables idle exit).
    pub async fn wait_for_idle_exit(&self) {
        if self.idle_timeout.is_zero() {
            std::future::pending::<()>().await;
            return;
        }

        loop {
            if self.active_ops.load(Ordering::Acquire) > 0 {
                self.notify.notified().await;
                continue;
            }

            let elapsed = self
                .last_activity
                .lock()
                .map(|ts| ts.elapsed())
                .unwrap_or_default();

            if elapsed >= self.idle_timeout {
                if self.active_ops.load(Ordering::Acquire) == 0 {
                    return;
                }
                continue;
            }

            let remaining = self.idle_timeout.saturating_sub(elapsed);
            tokio::select! {
                _ = tokio::time::sleep(remaining) => {},
                _ = self.notify.notified() => {},
            }
        }
    }
}

/// RAII token holding an active operation slot in `IdleTracker`.
pub struct ActivityGuard {
    tracker: Arc<IdleTracker>,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        if let Ok(mut ts) = self.tracker.last_activity.lock() {
            *ts = Instant::now();
        }
        self.tracker.active_ops.fetch_sub(1, Ordering::AcqRel);
        self.tracker.notify.notify_waiters();
    }
}

/// Runtime filesystem paths for `HelperService` (overridable in unit tests).
#[derive(Debug, Clone)]
pub struct HelperPaths {
    pub repo_scan_dirs: Vec<PathBuf>,
    pub repo_write_dir: PathBuf,
    pub rpm_stage_dir: PathBuf,
    pub max_rpm_bytes: u64,
}

impl Default for HelperPaths {
    fn default() -> Self {
        Self {
            repo_scan_dirs: DNF5_REPOS_DIRS.iter().map(PathBuf::from).collect(),
            repo_write_dir: PathBuf::from(DEFAULT_REPO_WRITE_DIR),
            rpm_stage_dir: PathBuf::from(HELPER_RPM_STAGE_DIR),
            max_rpm_bytes: DEFAULT_MAX_RPM_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
struct StagedRpmEntry {
    path: PathBuf,
    created_at: Instant,
}

#[derive(Debug, Default)]
struct StagedRpmRegistry {
    by_uid: HashMap<u32, StagedRpmEntry>,
}

impl StagedRpmRegistry {
    fn sweep_expired(&mut self, ttl: Duration) {
        let now = Instant::now();
        self.by_uid.retain(|_, entry| {
            let expired = now.duration_since(entry.created_at) >= ttl || !entry.path.exists();
            if expired {
                let _ = std::fs::remove_file(&entry.path);
            }
            !expired
        });
    }

    fn check_uid_available(&mut self, uid: u32, ttl: Duration) -> Result<(), FdoError> {
        self.sweep_expired(ttl);
        if self.by_uid.contains_key(&uid) {
            return Err(FdoError::Failed(format!(
                "UID {uid} already has an active staged RPM (max 1 per UID; expires after 10 minutes)"
            )));
        }
        Ok(())
    }

    fn record(&mut self, uid: u32, path: PathBuf) {
        self.by_uid.insert(
            uid,
            StagedRpmEntry {
                path,
                created_at: Instant::now(),
            },
        );
    }
}

/// Remove expired `.rpm` files older than `ttl` from `stage_dir`.
pub fn sweep_stale_staged_rpms(stage_dir: &Path, ttl: Duration) {
    let Ok(entries) = std::fs::read_dir(stage_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rpm") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let expired = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|age| age >= ttl)
            .unwrap_or(false);
        if expired {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Snapshot state of an asynchronous `dev.boreal.Helper1.Job`.
#[derive(Debug, Clone)]
struct JobState {
    status: String,
    exit_code: i32,
    stdout: String,
    stderr: String,
    error: String,
}

/// Tracked asynchronous helper job exported at `/dev/boreal/Helper1/jobs/<uuid>`.
#[derive(Debug, Clone)]
pub struct HelperJob {
    state: Arc<Mutex<JobState>>,
}

impl HelperJob {
    fn new_running() -> Self {
        Self {
            state: Arc::new(Mutex::new(JobState {
                status: "running".to_string(),
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                error: String::new(),
            })),
        }
    }

    fn finish_output(&self, out: &ExecOutput) {
        if let Ok(mut s) = self.state.lock() {
            s.status = if out.success() {
                "succeeded".to_string()
            } else {
                "failed".to_string()
            };
            s.exit_code = out.exit_code;
            s.stdout = out.stdout.clone();
            s.stderr = out.stderr.clone();
            if !out.success() && s.error.is_empty() {
                s.error = format!("subprocess exited with status {}", out.exit_code);
            }
        }
    }

    fn finish_error(&self, err: &str) {
        if let Ok(mut s) = self.state.lock() {
            s.status = "failed".to_string();
            s.exit_code = -1;
            s.error = err.to_string();
        }
    }
}

#[zbus::interface(name = "dev.boreal.Helper1.Job")]
impl HelperJob {
    #[zbus(name = "GetStatus")]
    fn get_status(&self) -> (String, i32, String, String, String) {
        self.state
            .lock()
            .map(|s| {
                (
                    s.status.clone(),
                    s.exit_code,
                    s.stdout.clone(),
                    s.stderr.clone(),
                    s.error.clone(),
                )
            })
            .unwrap_or_else(|_| {
                (
                    "failed".to_string(),
                    -1,
                    String::new(),
                    String::new(),
                    "job state poisoned".to_string(),
                )
            })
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

/// Core `dev.boreal.Helper1` System D-Bus service implementation.
pub struct HelperService {
    runner: CommandRunner,
    paths: HelperPaths,
    idle: Arc<IdleTracker>,
    staged_rpms: Arc<Mutex<StagedRpmRegistry>>,
}

impl HelperService {
    pub fn new(runner: CommandRunner, paths: HelperPaths, idle: Arc<IdleTracker>) -> Self {
        Self {
            runner,
            paths,
            idle,
            staged_rpms: Arc::new(Mutex::new(StagedRpmRegistry::default())),
        }
    }

    async fn authorize(
        &self,
        conn: &zbus::Connection,
        header: &Header<'_>,
        action: HelperAction,
    ) -> Result<String, FdoError> {
        let sender = header
            .sender()
            .map(|s| s.as_str().to_string())
            .ok_or(PolkitError::MissingSender)?;
        check_authorization(conn, &sender, action, HashMap::new()).await?;
        Ok(sender)
    }

    async fn caller_uid(&self, conn: &zbus::Connection, sender: &str) -> Result<u32, FdoError> {
        let dbus = zbus::fdo::DBusProxy::new(conn)
            .await
            .map_err(|e| FdoError::Failed(format!("DBusProxy failed: {e}")))?;
        let bus_name = zbus::names::BusName::try_from(sender)
            .map_err(|e| FdoError::InvalidArgs(format!("invalid sender bus name: {e}")))?;
        dbus.get_connection_unix_user(bus_name)
            .await
            .map_err(|e| FdoError::Failed(format!("GetConnectionUnixUser failed: {e}")))
    }

    async fn spawn_command_job(
        &self,
        conn: &zbus::Connection,
        op: &'static str,
        spec: CommandSpec,
        permit: OwnedSemaphorePermit,
        rollback_precheck: Option<CommandSpec>,
    ) -> Result<OwnedObjectPath, FdoError> {
        let job_id = Uuid::now_v7().simple().to_string();
        let path_str = format!("{HELPER_BUS_PATH}/jobs/{job_id}");
        let job_path = OwnedObjectPath::try_from(path_str)
            .map_err(|e| FdoError::Failed(format!("invalid job object path: {e}")))?;

        let job = HelperJob::new_running();
        conn.object_server()
            .at(job_path.as_str(), job.clone())
            .await
            .map_err(|e| FdoError::Failed(format!("failed to export job object: {e}")))?;

        let runner = self.runner.clone();
        let activity = self.idle.enter();
        let conn_clone = conn.clone();
        let job_path_clone = job_path.clone();

        tokio::spawn(async move {
            let _activity = activity;
            let _permit = permit;

            if let Some(precheck_spec) = rollback_precheck {
                match runner.run_with_permit(&precheck_spec, op, &_permit).await {
                    Ok(plan_out) => {
                        if let Err(prot_err) =
                            check_protected_packages_in_output(&plan_out.stdout, &plan_out.stderr)
                        {
                            let msg = prot_err.to_string();
                            job.finish_error(&msg);
                            emit_job_completed(
                                &conn_clone,
                                &job_path_clone,
                                false,
                                -1,
                                "",
                                "",
                                &msg,
                            )
                            .await;
                            return;
                        }
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        job.finish_error(&msg);
                        emit_job_completed(&conn_clone, &job_path_clone, false, -1, "", "", &msg)
                            .await;
                        return;
                    }
                }
            }

            match runner.run_with_permit(&spec, op, &_permit).await {
                Ok(out) => {
                    job.finish_output(&out);
                    let err_msg = if out.success() {
                        String::new()
                    } else {
                        format!("subprocess exited with status {}", out.exit_code)
                    };
                    emit_job_completed(
                        &conn_clone,
                        &job_path_clone,
                        out.success(),
                        out.exit_code,
                        &out.stdout,
                        &out.stderr,
                        &err_msg,
                    )
                    .await;
                }
                Err(e) => {
                    let msg = e.to_string();
                    job.finish_error(&msg);
                    emit_job_completed(&conn_clone, &job_path_clone, false, -1, "", "", &msg).await;
                }
            }
        });

        Ok(job_path)
    }

    /// Core unprivileged/testable implementation of `DnfRepoAddFromFd` (after Polkit auth).
    pub async fn repo_add_from_fd_inner(
        &self,
        fd: BorrowedFd<'_>,
        slug: &str,
    ) -> Result<(bool, String), FdoError> {
        self.runner.require_mutable_host("DnfRepoAddFromFd")?;
        let _permit = self.runner.try_acquire_lane(JobLane::Mutating)?;

        let raw = read_bounded_repo_fd(fd, MAX_REPO_INI_BYTES)?;
        let existing_ids = scan_existing_repo_ids(&self.paths.repo_scan_dirs);
        let (repo_id, canonical_ini) = validate_and_sanitize_repo_ini(&raw, slug, &existing_ids)?;

        let filename = repo_filename_for_slug(slug)?;
        let dest_path = self.paths.repo_write_dir.join(filename);

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&dest_path)
            .map_err(|e| {
                FdoError::Failed(format!(
                    "failed to create `{}` with O_CREAT|O_EXCL: {e}",
                    dest_path.display()
                ))
            })?;

        if let Err(e) = fchmod(&file, Mode::from_raw_mode(0o644))
            .map_err(|err| std::io::Error::from_raw_os_error(err.raw_os_error()))
            .and_then(|()| file.write_all(canonical_ini.as_bytes()))
            .and_then(|()| file.sync_all())
        {
            let _ = std::fs::remove_file(&dest_path);
            return Err(FdoError::Failed(format!(
                "failed to write `{}`: {e}",
                dest_path.display()
            )));
        }

        self.runner.best_effort_restorecon(&dest_path).await;
        info!(repo_id = %repo_id, path = %dest_path.display(), "added sanitized repository");
        Ok((true, repo_id))
    }

    /// Core unprivileged/testable implementation of `DnfRepoRemove` (after Polkit auth).
    pub fn repo_remove_inner(&self, repo_id: &str) -> Result<bool, FdoError> {
        self.runner.require_mutable_host("DnfRepoRemove")?;
        let _permit = self.runner.try_acquire_lane(JobLane::Mutating)?;

        let target_id = validate_repo_id(repo_id)?;
        let entries = std::fs::read_dir(&self.paths.repo_write_dir).map_err(|e| {
            FdoError::Failed(format!(
                "failed to read `{}`: {e}",
                self.paths.repo_write_dir.display()
            ))
        })?;

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".repo") {
                continue;
            }
            // Refuse to remove distro-owned Fedora repo definitions even if present in /etc/yum.repos.d/.
            if !name.starts_with("boreal-")
                && (name.starts_with("fedora") || name.starts_with("updates"))
            {
                continue;
            }
            // Never follow symlinks inside `/etc/yum.repos.d/`.
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(parsed) = Ini::load_from_str_opt(&content, strict_ini_parse_opt()) else {
                continue;
            };

            let sections: Vec<&str> = parsed.iter().filter_map(|(s, _)| s).collect();
            if sections.len() == 1 && sections[0] == target_id {
                std::fs::remove_file(&path).map_err(|e| {
                    FdoError::Failed(format!("failed to remove `{}`: {e}", path.display()))
                })?;
                info!(repo_id = %target_id, path = %path.display(), "removed managed repository");
                return Ok(true);
            }
        }

        Err(FdoError::Failed(format!(
            "no single-section user-managed repository `{target_id}` found in `{}`",
            self.paths.repo_write_dir.display()
        )))
    }

    /// Core unprivileged/testable implementation of `DnfStageLocalRpmFromFd` (after Polkit auth).
    pub async fn stage_local_rpm_inner(
        &self,
        uid: u32,
        fd: BorrowedFd<'_>,
        sha256_hex: &str,
    ) -> Result<String, FdoError> {
        self.runner.require_mutable_host("DnfStageLocalRpmFromFd")?;
        let _permit = self.runner.try_acquire_lane(JobLane::Mutating)?;

        {
            let mut reg = self
                .staged_rpms
                .lock()
                .map_err(|_| FdoError::Failed("staged RPM registry lock poisoned".to_string()))?;
            reg.check_uid_available(uid, STAGED_RPM_TTL)?;
        }

        std::fs::create_dir_all(&self.paths.rpm_stage_dir).map_err(|e| {
            FdoError::Failed(format!(
                "failed to create RPM staging dir `{}`: {e}",
                self.paths.rpm_stage_dir.display()
            ))
        })?;

        let staged_path = validate_rpm_fd_and_stage(
            fd,
            sha256_hex,
            &self.paths.rpm_stage_dir,
            self.paths.max_rpm_bytes,
        )?;

        self.runner.best_effort_restorecon(&staged_path).await;

        {
            let mut reg = self
                .staged_rpms
                .lock()
                .map_err(|_| FdoError::Failed("staged RPM registry lock poisoned".to_string()))?;
            reg.record(uid, staged_path.clone());
        }

        let path_str = staged_path
            .to_str()
            .ok_or_else(|| FdoError::Failed("staged RPM path is not valid UTF-8".to_string()))?
            .to_string();
        info!(uid, path = %path_str, "staged verified local RPM");
        Ok(path_str)
    }
}

async fn emit_job_completed(
    conn: &zbus::Connection,
    job_path: &OwnedObjectPath,
    ok: bool,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
    error: &str,
) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, HelperJob>(job_path.as_str())
        .await
        && let Err(e) = HelperJob::completed(
            iface_ref.signal_emitter(),
            ok,
            exit_code,
            stdout,
            stderr,
            error,
        )
        .await
    {
        warn!(path = %job_path, error = %e, "failed to emit HelperJob.Completed signal");
    }
}

#[zbus::interface(name = "dev.boreal.Helper1")]
impl HelperService {
    #[zbus(name = "DnfHistoryUndoPlan")]
    async fn dnf_history_undo_plan(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        tx_id: u64,
    ) -> Result<HashMap<String, OwnedValue>, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::DnfInspect)
            .await?;

        let spec = build_dnf_history_undo_plan(tx_id)?;
        let out = self.runner.run(&spec, "DnfHistoryUndoPlan").await?;
        let classification = classify_undo_plan(&out);
        let feasible = matches!(classification, "feasible_clean" | "feasible_with_removals");

        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        map.insert("tx_id".to_string(), OwnedValue::from(tx_id));
        map.insert("feasible".to_string(), OwnedValue::from(feasible));
        map.insert("exit_code".to_string(), OwnedValue::from(out.exit_code));
        map.insert(
            "classification".to_string(),
            OwnedValue::try_from(zbus::zvariant::Value::from(classification))
                .map_err(|e| FdoError::Failed(e.to_string()))?,
        );
        map.insert(
            "stdout".to_string(),
            OwnedValue::try_from(zbus::zvariant::Value::from(out.stdout))
                .map_err(|e| FdoError::Failed(e.to_string()))?,
        );
        map.insert(
            "stderr".to_string(),
            OwnedValue::try_from(zbus::zvariant::Value::from(out.stderr))
                .map_err(|e| FdoError::Failed(e.to_string()))?,
        );
        Ok(map)
    }

    #[zbus(name = "DnfHistoryUndoExecute")]
    async fn dnf_history_undo_execute(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        tx_id: u64,
        skip_unavailable: bool,
        ignore_extras: bool,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::DnfHistoryUndo)
            .await?;

        let spec = build_dnf_history_undo_execute(
            tx_id,
            DnfHistoryUndoOptions {
                skip_unavailable,
                ignore_extras,
                ignore_installed: false,
            },
        )?;
        self.runner
            .check_host_gate(&spec, "DnfHistoryUndoExecute")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(conn, "DnfHistoryUndoExecute", spec, permit, None)
            .await
    }

    #[zbus(name = "DnfHistoryRollbackExecute")]
    async fn dnf_history_rollback_execute(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        tx_id: u64,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::DnfHistoryRollback)
            .await?;

        let plan_spec = build_dnf_history_rollback_plan(tx_id)?;
        let exec_spec = build_dnf_history_rollback_execute(tx_id)?;
        self.runner
            .check_host_gate(&exec_spec, "DnfHistoryRollbackExecute")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(
            conn,
            "DnfHistoryRollbackExecute",
            exec_spec,
            permit,
            Some(plan_spec),
        )
        .await
    }

    #[zbus(name = "DnfRepoAddFromFd")]
    async fn dnf_repo_add_from_fd(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        repo_fd: OwnedFd,
        slug: String,
    ) -> Result<(bool, String), FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::RepoManage)
            .await?;
        self.repo_add_from_fd_inner(repo_fd.as_fd(), &slug).await
    }

    #[zbus(name = "DnfRepoRemove")]
    async fn dnf_repo_remove(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        repo_id: String,
    ) -> Result<bool, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::RepoManage)
            .await?;
        self.repo_remove_inner(&repo_id)
    }

    #[zbus(name = "DnfCoprSet")]
    async fn dnf_copr_set(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        owner_project: String,
        enabled: bool,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::RepoCopr)
            .await?;

        let spec = build_dnf_copr_set(&owner_project, enabled)?;
        self.runner.check_host_gate(&spec, "DnfCoprSet")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(conn, "DnfCoprSet", spec, permit, None)
            .await
    }

    #[zbus(name = "DnfStageLocalRpmFromFd")]
    async fn dnf_stage_local_rpm_from_fd(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        rpm_fd: OwnedFd,
        sha256_hex: String,
    ) -> Result<String, FdoError> {
        let _activity = self.idle.enter();
        let sender = self
            .authorize(conn, &header, HelperAction::DnfStageRpm)
            .await?;
        let uid = self.caller_uid(conn, &sender).await?;
        self.stage_local_rpm_inner(uid, rpm_fd.as_fd(), &sha256_hex)
            .await
    }

    #[zbus(name = "BootcStatus")]
    async fn bootc_status(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<String, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::BootcInspect)
            .await?;

        let spec = build_bootc_status();
        let out = self.runner.run(&spec, "BootcStatus").await?;
        if !out.success() {
            return Err(FdoError::Failed(format!(
                "bootc status failed ({}): {}",
                out.exit_code,
                out.stderr.trim()
            )));
        }
        Ok(out.stdout)
    }

    #[zbus(name = "BootcUpgrade")]
    async fn bootc_upgrade(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        download_only: bool,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::BootcUpgrade)
            .await?;

        let spec = build_bootc_upgrade(download_only);
        self.runner.check_host_gate(&spec, "BootcUpgrade")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(conn, "BootcUpgrade", spec, permit, None)
            .await
    }

    #[zbus(name = "BootcSwitch")]
    async fn bootc_switch(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        image_ref: String,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::BootcSwitch)
            .await?;

        let spec = build_bootc_switch(&image_ref)?;
        self.runner.check_host_gate(&spec, "BootcSwitch")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(conn, "BootcSwitch", spec, permit, None)
            .await
    }

    #[zbus(name = "BootcRollback")]
    async fn bootc_rollback(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<OwnedObjectPath, FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::BootcRollback)
            .await?;

        let spec = build_bootc_rollback();
        self.runner.check_host_gate(&spec, "BootcRollback")?;
        let permit = self.runner.try_acquire_lane(JobLane::Mutating)?;
        self.spawn_command_job(conn, "BootcRollback", spec, permit, None)
            .await
    }

    #[zbus(name = "SysextRefresh")]
    async fn sysext_refresh(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        action: String,
    ) -> Result<(bool, String), FdoError> {
        let _activity = self.idle.enter();
        self.authorize(conn, &header, HelperAction::SysextManage)
            .await?;

        let spec = build_sysext_refresh(&action)?;
        let out = self.runner.run(&spec, "SysextRefresh").await?;
        let detail = if out.stderr.trim().is_empty() {
            out.stdout.trim().to_string()
        } else if out.stdout.trim().is_empty() {
            out.stderr.trim().to_string()
        } else {
            format!("{}\n{}", out.stdout.trim(), out.stderr.trim())
        };
        Ok((out.success(), detail))
    }
}

/// Read up to `max_bytes` from a regular file (or memfd) descriptor, rejecting oversized
/// payloads and non-regular descriptors.
fn read_bounded_repo_fd(fd: BorrowedFd<'_>, max_bytes: usize) -> Result<Vec<u8>, ValidationError> {
    let st = fstat(fd).map_err(|e| ValidationError::Io(format!("fstat repo_fd failed: {e}")))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(ValidationError::Io(
            "repo_fd must refer to a regular file or memfd".to_string(),
        ));
    }

    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut offset: u64 = 0;
    loop {
        let n = loop {
            match rustix_pread(fd, &mut chunk, offset) {
                Ok(n) => break n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => {
                    return Err(ValidationError::Io(format!("pread repo_fd failed: {e}")));
                }
            }
        };
        if n == 0 {
            break;
        }
        offset = offset.saturating_add(n as u64);
        out.extend_from_slice(&chunk[..n]);
        if out.len() > max_bytes {
            return Err(ValidationError::RepoSizeInvalid { actual: out.len() });
        }
    }
    Ok(out)
}

fn strict_ini_parse_opt() -> ParseOption {
    ParseOption {
        enabled_quote: false,
        enabled_escape: false,
        enabled_indented_mutiline_value: false,
        enabled_preserve_key_leading_whitespace: false,
    }
}

/// Scan all Fedora 45 DNF5 repo directories to collect existing repository section IDs.
pub fn scan_existing_repo_ids(dirs: &[PathBuf]) -> Vec<String> {
    let mut ids = Vec::new();

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("repo") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Ok(parsed) = Ini::load_from_str_opt(&content, strict_ini_parse_opt()) {
                for (sec, _) in parsed.iter() {
                    if let Some(id) = sec {
                        ids.push(id.trim().to_string());
                    }
                }
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::RPM_LEAD_MAGIC;
    use sha2::{Digest, Sha256};
    use std::fs::File;

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("boreal-svc-{prefix}-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_test_service(root: &Path, is_ostree: bool) -> HelperService {
        let distro_dir = root.join("distro.repos.d");
        let write_dir = root.join("yum.repos.d");
        let stage_dir = root.join("rpms");
        std::fs::create_dir_all(&distro_dir).unwrap();
        std::fs::create_dir_all(&write_dir).unwrap();
        std::fs::create_dir_all(&stage_dir).unwrap();

        std::fs::write(
            distro_dir.join("fedora.repo"),
            "[fedora]\nname=Fedora\nbaseurl=https://mirrors.fedoraproject.org/\ngpgcheck=1\n",
        )
        .unwrap();

        HelperService::new(
            CommandRunner::with_host_mode(is_ostree),
            HelperPaths {
                repo_scan_dirs: vec![distro_dir, write_dir.clone()],
                repo_write_dir: write_dir,
                rpm_stage_dir: stage_dir,
                max_rpm_bytes: DEFAULT_MAX_RPM_BYTES,
            },
            IdleTracker::new(Duration::from_secs(30)),
        )
    }

    #[tokio::test]
    async fn service_repo_add_and_remove_enforces_isolation_and_atomic_gate() {
        let tmp = TestTempDir::new("repo-lifecycle");
        let svc = make_test_service(tmp.path(), false);

        // Collision with distro `[fedora]` repo must be rejected.
        let collision_file = tmp.path().join("collision.repo");
        std::fs::write(
            &collision_file,
            "[fedora]\nname=Evil\nbaseurl=https://evil.example/\ngpgcheck=1\n",
        )
        .unwrap();
        let fd = File::open(&collision_file).unwrap();
        assert!(
            svc.repo_add_from_fd_inner(fd.as_fd(), "evil")
                .await
                .is_err()
        );

        // Valid custom repo writes `boreal-acme.repo` with O_CREAT|O_EXCL.
        let valid_file = tmp.path().join("valid.repo");
        std::fs::write(
            &valid_file,
            "[acme-tools]\nname=Acme Tools\nbaseurl=https://acme.example/f45/\ngpgcheck=1\n",
        )
        .unwrap();
        let fd = File::open(&valid_file).unwrap();
        let (ok, repo_id) = svc
            .repo_add_from_fd_inner(fd.as_fd(), "acme")
            .await
            .unwrap();
        assert!(ok);
        assert_eq!(repo_id, "acme-tools");
        assert!(svc.paths.repo_write_dir.join("boreal-acme.repo").exists());

        // Second add with same slug fails O_EXCL cleanly (and repo_id collision).
        let fd2 = File::open(&valid_file).unwrap();
        assert!(
            svc.repo_add_from_fd_inner(fd2.as_fd(), "acme")
                .await
                .is_err()
        );

        // Refuses to remove distro `fedora` repo located outside `repo_write_dir`.
        assert!(svc.repo_remove_inner("fedora").is_err());

        // Removes managed `acme-tools` cleanly.
        assert!(svc.repo_remove_inner("acme-tools").unwrap());
        assert!(!svc.paths.repo_write_dir.join("boreal-acme.repo").exists());

        // Refuses to follow symlinks or delete multi-section repo files inside `repo_write_dir`.
        let external_target = tmp.path().join("external.repo");
        std::fs::write(
            &external_target,
            "[symlinked-repo]\nname=Ext\nbaseurl=https://example.com/\ngpgcheck=1\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            &external_target,
            svc.paths.repo_write_dir.join("boreal-sym.repo"),
        )
        .unwrap();
        assert!(svc.repo_remove_inner("symlinked-repo").is_err());
        assert!(external_target.exists());

        std::fs::write(
            svc.paths.repo_write_dir.join("multi.repo"),
            "[multi-a]\nname=A\nbaseurl=https://a.example/\ngpgcheck=1\n[multi-b]\nname=B\nbaseurl=https://b.example/\ngpgcheck=1\n",
        )
        .unwrap();
        assert!(svc.repo_remove_inner("multi-a").is_err());

        // Atomic host rejects repo mutations completely.
        let atomic_svc = make_test_service(tmp.path(), true);
        let fd3 = File::open(&valid_file).unwrap();
        assert!(
            atomic_svc
                .repo_add_from_fd_inner(fd3.as_fd(), "acme")
                .await
                .is_err()
        );
        assert!(atomic_svc.repo_remove_inner("acme-tools").is_err());
    }

    #[test]
    fn sweep_stale_staged_rpms_removes_only_expired_regular_rpms() {
        let tmp = TestTempDir::new("sweep-rpms");
        let rpm_file = tmp.path().join("old.rpm");
        let keep_other = tmp.path().join("notes.txt");
        let target_rpm = tmp.path().join("target-keep.rpm");
        std::fs::write(&rpm_file, b"rpm").unwrap();
        std::fs::write(&keep_other, b"txt").unwrap();
        std::fs::write(&target_rpm, b"keep").unwrap();

        // With large TTL, fresh RPM stays.
        sweep_stale_staged_rpms(tmp.path(), Duration::from_secs(3600));
        assert!(rpm_file.exists());
        assert!(keep_other.exists());

        // Symlink ending in `.rpm` must not be deleted by sweep.
        let sym_rpm = tmp.path().join("link.rpm");
        std::os::unix::fs::symlink(&target_rpm, &sym_rpm).unwrap();

        // With zero TTL, regular `.rpm` files expire, non-`.rpm` and symlinks stay.
        sweep_stale_staged_rpms(tmp.path(), Duration::ZERO);
        assert!(!rpm_file.exists());
        assert!(keep_other.exists());
        assert!(sym_rpm.symlink_metadata().is_ok());
    }

    #[tokio::test]
    async fn service_rpm_staging_enforces_per_uid_cap_and_atomic_gate() {
        let tmp = TestTempDir::new("rpm-uid-cap");
        let svc = make_test_service(tmp.path(), false);

        let src_path = tmp.path().join("pkg.rpm");
        let mut payload = Vec::from(RPM_LEAD_MAGIC);
        payload.extend_from_slice(b"valid-rpm-bytes-for-service-test");
        std::fs::write(&src_path, &payload).unwrap();
        let sha = hex::encode(Sha256::digest(&payload));

        let f1 = File::open(&src_path).unwrap();
        let staged = svc
            .stage_local_rpm_inner(1000, f1.as_fd(), &sha)
            .await
            .unwrap();
        assert!(Path::new(&staged).exists());

        // Second concurrent staged RPM for same UID 1000 must be rejected (max 1 per UID).
        let f2 = File::open(&src_path).unwrap();
        assert!(
            svc.stage_local_rpm_inner(1000, f2.as_fd(), &sha)
                .await
                .is_err()
        );

        // Different UID 1001 is allowed independently.
        let f3 = File::open(&src_path).unwrap();
        let staged_other = svc
            .stage_local_rpm_inner(1001, f3.as_fd(), &sha)
            .await
            .unwrap();
        assert!(Path::new(&staged_other).exists());

        // Atomic host rejects RPM staging outright.
        let atomic_svc = make_test_service(tmp.path(), true);
        let f4 = File::open(&src_path).unwrap();
        assert!(
            atomic_svc
                .stage_local_rpm_inner(1002, f4.as_fd(), &sha)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn idle_tracker_waits_for_active_jobs_then_exits() {
        let tracker = IdleTracker::new(Duration::from_millis(40));
        let guard = tracker.enter();
        assert_eq!(tracker.active_count(), 1);

        let t_clone = Arc::clone(&tracker);
        let handle = tokio::spawn(async move {
            t_clone.wait_for_idle_exit().await;
        });

        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(
            !handle.is_finished(),
            "idle tracker must NOT exit while an active job guard is held"
        );

        drop(guard);
        tokio::time::timeout(Duration::from_millis(250), handle)
            .await
            .expect("idle tracker should exit promptly once jobs finish")
            .unwrap();
    }
}
