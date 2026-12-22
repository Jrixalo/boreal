// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `boreald` Session D-Bus Service (`dev.boreal.Store1` at `/dev/boreal/Store1`),
//! multi-domain persistent transaction executor, `dev.boreal.Helper1` bridge,
//! startup crash recovery, and 45-second exit-on-idle state machine.
//!
//! Interfaces exported on `/dev/boreal/Store1`:
//! - `dev.boreal.Store1.Catalog`: `GetHostProfile`, `Search`, `GetApp`, `CatalogStats`,
//!   `TriggerSync`, `NotifyCatalogUpdated`, and `CatalogUpdated` signal.
//! - `dev.boreal.Store1.Updates`: `GetUpdatePlan`, `GetCoexistenceStatus`, `HelperAvailable`.
//! - `dev.boreal.Store1.Transactions`: `ListQueue`, `Plan`, `EnqueuePlan`, `CancelTx`,
//!   `PauseTx`, `ResumeTx`, `ReorderQueue`, `RespondPrompt`, `MigrateFlatpakSource`,
//!   `HelperAvailable`, plus `StateChanged` & `PromptRequired` signals.
//! - `dev.boreal.Store1.Recovery`: `ListHistory`, `PlanUndo`, `HelperAvailable`.
//! - `dev.boreal.Store1.Permissions`: `GetFlatpakOverrides`, `ResetFlatpakOverrides`.

use crate::executor::{
    DEFAULT_PROMPT_TIMEOUT, EnqueueRequest, LockDomain, RealBackendRunner, TxBroadcastEvent,
    TxExecutor, TxRunner,
};
use crate::helper_client::HelperClient;
use crate::search_providers::{
    BorealKRunnerProvider, BorealSearchProvider2, KRUNNER_PATH, SEARCH_PROVIDER_PATH,
};
use crate::sync::{SyncConfig, run_sync};
use anyhow::{Context, Result, bail};
use boreal_backends::atomic::AtomicBackend;
use boreal_backends::coexistence::CoexistenceManager;
use boreal_backends::dnf5::Dnf5Backend;
use boreal_backends::flatpak::{
    AppDataSnapshot, FlatpakBackend, FlatpakPaths, MigrationExecOptions,
};
use boreal_backends::fwupd::{FwupdBackend, detect_tpm2_luks_host};
use boreal_backends::host::HostProbe;
use boreal_backends::traits::{
    CatalogBackend, FirmwareBackend, HistoryEntry, MigrationOutcome, MigrationPlan,
    OsDeploymentBackend, TransactionBackend, UndoPlan,
};
use boreal_backends::updates::TwoLaneClassifier;
use boreal_core::db::{AutoMaskRecord, BootCoordinationRecord, TxStepRecord};
use boreal_core::paths::{SESSION_BUS_NAME, SESSION_BUS_PATH};
use boreal_core::trust::{
    AntiFeatureInput, ProvenanceInput, TrustInput, WaylandFitInput, assess_trust,
};
use boreal_core::{
    AntiFeature, AppRecord, BinaryRecord, BorealPaths, CatalogDb, HostMode, HostProfile,
    InstallScope, PackageRecord, PermissionEntry, SearchEngine, SearchFilters, SearchHit,
    SourceKind, StateDb, TrustAssessment, TxRecord, TxState, UpdateLane, strip_desktop_suffix,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, OnceCell};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use zbus::fdo;
use zbus::object_server::SignalEmitter;

/// Configuration for running the `boreald` session D-Bus daemon.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub paths: BorealPaths,
    pub data_dir: Option<PathBuf>,
    pub idle_timeout_sec: u64,
    pub prompt_timeout_sec: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            paths: BorealPaths::resolve(),
            data_dir: None,
            idle_timeout_sec: 45,
            prompt_timeout_sec: DEFAULT_PROMPT_TIMEOUT.as_secs(),
        }
    }
}

/// Complete JSON payload returned by `dev.boreal.Store1.Catalog.GetApp(canonical_id)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDetailDto {
    pub app: AppRecord,
    pub packages: Vec<PackageRecord>,
    pub binaries: Vec<BinaryRecord>,
    pub permissions: Vec<PermissionEntry>,
    pub anti_features: Vec<AntiFeature>,
    pub trust: TrustAssessment,
}

/// JSON payload returned by `dev.boreal.Store1.Transactions.MigrateFlatpakSource`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrateFlatpakResult {
    pub dry_run: bool,
    pub tx_id: String,
    pub plan: MigrationPlan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MigrationOutcome>,
}

/// JSON payload returned by `dev.boreal.Store1.Recovery.ListHistory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryHistoryDto {
    pub boreald_transactions: Vec<TxRecord>,
    pub dnf5_history: Vec<HistoryEntry>,
    pub flatpak_snapshots: Vec<AppDataSnapshot>,
    pub auto_masks: Vec<AutoMaskRecord>,
    pub boot_coordination: Vec<BootCoordinationRecord>,
    pub helper_available: bool,
}

/// JSON payload returned by `dev.boreal.Store1.Recovery.PlanUndo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoPlanDto {
    pub backend: String,
    pub tx_ref: String,
    pub feasible: bool,
    pub helper_required: bool,
    pub helper_available: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dnf_undo_plan: Option<UndoPlan>,
    #[serde(default)]
    pub details: serde_json::Value,
}

/// Startup crash-recovery summary from inspecting `state.db`.
#[derive(Debug, Clone, Default)]
pub struct StartupRecoveryReport {
    pub boot_id: String,
    pub recovered_interrupted: Vec<TxRecord>,
    pub staged_reboot: Vec<TxRecord>,
    pub pending_boot_coordinations: usize,
}

/// 45-second exit-on-idle state machine tracking activity timestamps and active jobs.
pub struct IdleTracker {
    timeout: Duration,
    last_activity: Mutex<Instant>,
    active_jobs: AtomicUsize,
    notify: Notify,
}

impl IdleTracker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            last_activity: Mutex::new(Instant::now()),
            active_jobs: AtomicUsize::new(0),
            notify: Notify::new(),
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Record fresh client activity, resetting the idle countdown.
    pub fn touch(&self) {
        if let Ok(mut guard) = self.last_activity.lock() {
            *guard = Instant::now();
        }
        self.notify.notify_waiters();
    }

    /// Acquire a scoped job guard preventing idle exit until dropped.
    pub fn start_job(self: &Arc<Self>) -> ActiveJobGuard {
        self.active_jobs.fetch_add(1, Ordering::SeqCst);
        self.touch();
        ActiveJobGuard {
            tracker: Arc::clone(self),
        }
    }

    pub fn active_jobs(&self) -> usize {
        self.active_jobs.load(Ordering::SeqCst)
    }

    pub fn elapsed_idle(&self) -> Duration {
        self.last_activity
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO)
    }

    /// Returns true strictly when `active_jobs == 0 && idle >= timeout`.
    pub fn should_exit_at(&self, now: Instant) -> bool {
        if self.active_jobs.load(Ordering::SeqCst) > 0 {
            return false;
        }
        let last = self.last_activity.lock().map(|t| *t).unwrap_or(now);
        now.saturating_duration_since(last) >= self.timeout
    }

    /// Sleep until `idle >= timeout && active_jobs == 0`.
    /// If `timeout` is `Duration::ZERO`, waits indefinitely (idle exit disabled).
    pub async fn wait_until_idle(&self) {
        if self.timeout.is_zero() {
            std::future::pending::<()>().await;
            return;
        }

        loop {
            if self.active_jobs.load(Ordering::SeqCst) > 0 {
                self.notify.notified().await;
                continue;
            }

            let elapsed = self.elapsed_idle();
            if elapsed >= self.timeout && self.active_jobs.load(Ordering::SeqCst) == 0 {
                return;
            }

            let remaining = self.timeout.saturating_sub(elapsed);
            tokio::select! {
                _ = tokio::time::sleep(remaining) => {
                    if self.active_jobs.load(Ordering::SeqCst) == 0
                        && self.elapsed_idle() >= self.timeout
                    {
                        return;
                    }
                }
                _ = self.notify.notified() => {}
            }
        }
    }
}

/// RAII guard decrementing `IdleTracker::active_jobs` and resetting the idle timer on drop.
pub struct ActiveJobGuard {
    tracker: Arc<IdleTracker>,
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        self.tracker.active_jobs.fetch_sub(1, Ordering::SeqCst);
        self.tracker.touch();
    }
}

/// Shared runtime state across all `dev.boreal.Store1` and desktop search provider interfaces.
pub struct DaemonState {
    pub paths: BorealPaths,
    pub data_dir: Option<PathBuf>,
    pub flatpak_paths: Option<FlatpakPaths>,
    pub boot_id: String,
    pub state_db: Arc<Mutex<StateDb>>,
    pub catalog_db: Arc<Mutex<Option<CatalogDb>>>,
    pub search_engine: Arc<SearchEngine>,
    pub host_profile: Arc<OnceCell<HostProfile>>,
    pub idle: Arc<IdleTracker>,
    pub helper: HelperClient,
    pub executor: TxExecutor,
}

impl DaemonState {
    pub fn open(config: &DaemonConfig) -> Result<Arc<Self>> {
        Self::open_with_flatpak_paths(config, None)
    }

    /// Open `DaemonState` with isolated `FlatpakPaths`.
    ///
    /// Note: `executor` starts with `auto_dispatch = false` until `run_daemon` activates it
    /// (or a test explicitly enables it / uses [`DaemonState::open_with_components`]), preventing
    /// standalone library unit tests from mutating the live host's `dnf5` / `flatpak` state.
    pub fn open_with_flatpak_paths(
        config: &DaemonConfig,
        flatpak_paths: Option<FlatpakPaths>,
    ) -> Result<Arc<Self>> {
        let prompt_timeout = if config.prompt_timeout_sec == 0 {
            DEFAULT_PROMPT_TIMEOUT
        } else {
            Duration::from_secs(config.prompt_timeout_sec)
        };
        Self::open_with_components(
            config,
            flatpak_paths,
            HelperClient::new(),
            Arc::new(RealBackendRunner),
            prompt_timeout,
            false,
        )
    }

    /// Construct `DaemonState` with explicit `HelperClient`, `TxRunner`, prompt timeout, and
    /// auto-dispatch setting (ideal for deterministic integration tests and custom runners).
    pub fn open_with_components(
        config: &DaemonConfig,
        flatpak_paths: Option<FlatpakPaths>,
        helper: HelperClient,
        runner: Arc<dyn TxRunner>,
        prompt_timeout: Duration,
        auto_dispatch: bool,
    ) -> Result<Arc<Self>> {
        config.paths.ensure_dirs()?;
        let state_db = Arc::new(Mutex::new(
            StateDb::open(&config.paths)
                .context("failed to open StateDb during boreald startup")?,
        ));
        let catalog_db = CatalogDb::open_current(&config.paths).ok();
        let boot_id = read_boot_id();
        let idle = Arc::new(IdleTracker::new(Duration::from_secs(
            config.idle_timeout_sec,
        )));

        let executor = TxExecutor::with_runner(
            Arc::clone(&state_db),
            Arc::clone(&idle),
            helper.clone(),
            flatpak_paths.clone(),
            boot_id.clone(),
            prompt_timeout,
            runner,
        );
        executor.set_auto_dispatch(auto_dispatch);

        Ok(Arc::new(Self {
            paths: config.paths.clone(),
            data_dir: config.data_dir.clone(),
            flatpak_paths,
            boot_id,
            state_db,
            catalog_db: Arc::new(Mutex::new(catalog_db)),
            search_engine: Arc::new(SearchEngine::new()),
            host_profile: Arc::new(OnceCell::new()),
            idle,
            helper,
            executor,
        }))
    }

    /// Run startup crash recovery against `StateDb`, marking any mid-flight transactions
    /// as `InterruptedRecoverable` and reporting staged-reboot items.
    pub fn recover_on_startup(&self) -> Result<StartupRecoveryReport> {
        let now = jiff::Timestamp::now().as_second();
        let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
        let recovered_interrupted = db.recover_interrupted_transactions(&self.boot_id, now)?;
        let staged_reboot = db.list_staged_reboot_transactions()?;
        let pending_boot_coordinations = db
            .list_boot_coordination()?
            .into_iter()
            .filter(|c| c.status != "done" && c.status != "completed")
            .count();

        if !recovered_interrupted.is_empty() {
            warn!(
                count = recovered_interrupted.len(),
                boot_id = %self.boot_id,
                "recovered interrupted transactions from prior boreald run"
            );
        }
        if !staged_reboot.is_empty() {
            info!(
                count = staged_reboot.len(),
                "detected staged offline reboot transactions in state.db"
            );
        }
        if pending_boot_coordinations > 0 {
            info!(
                count = pending_boot_coordinations,
                "detected pending boot coordination steps in state.db"
            );
        }

        Ok(StartupRecoveryReport {
            boot_id: self.boot_id.clone(),
            recovered_interrupted,
            staged_reboot,
            pending_boot_coordinations,
        })
    }

    /// Force reload of the read-only `CatalogDb` handle from `paths.catalog_current()`.
    pub fn reload_catalog(&self) -> Option<u64> {
        let mut guard = self.catalog_db.lock().unwrap_or_else(|p| p.into_inner());
        match CatalogDb::open_current(&self.paths) {
            Ok(new_db) => {
                let gen_num = new_db.generation();
                *guard = Some(new_db);
                debug!(generation = ?gen_num, "reloaded active catalog generation");
                gen_num
            }
            Err(err) => {
                debug!(error = %err, "catalog.current not available during reload");
                *guard = None;
                None
            }
        }
    }

    /// Execute a read-only closure against the latest active `CatalogDb`, automatically
    /// opening or reopening if `catalog.current` swapped to a newer generation on disk.
    pub fn with_catalog<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&CatalogDb) -> Result<T>,
    {
        let mut guard = self.catalog_db.lock().unwrap_or_else(|p| p.into_inner());
        let on_disk_gen = current_symlink_generation(&self.paths);
        let need_open = match (&*guard, on_disk_gen) {
            (None, _) => true,
            (Some(db), Some(disk_gen)) => db.generation() != Some(disk_gen),
            (Some(_), None) => false,
        };
        if need_open {
            match CatalogDb::open_current(&self.paths) {
                Ok(db) => *guard = Some(db),
                Err(err) if guard.is_none() => return Err(err.into()),
                Err(_) => {}
            }
        }
        let db = guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("catalog database not initialized yet"))?;
        f(db)
    }

    /// Convenience search wrapper used by both `Catalog.Search` and desktop search providers.
    pub fn search_hits(&self, query: &str, filters: &SearchFilters) -> Result<Vec<SearchHit>> {
        self.with_catalog(|db| Ok(self.search_engine.search(db, query, filters)?))
    }

    /// Hydrate full `AppDetailDto` (app + packages + binaries + permissions + anti-features + trust).
    pub fn get_app_detail(&self, canonical_id: &str) -> Result<Option<AppDetailDto>> {
        let trimmed = canonical_id.trim();
        let stripped = strip_desktop_suffix(trimmed);

        self.with_catalog(|db| {
            let app = match db.get_app_by_canonical_id(trimmed)? {
                Some(a) => a,
                None if stripped != trimmed => match db.get_app_by_canonical_id(stripped)? {
                    Some(a) => a,
                    None => return Ok(None),
                },
                None => return Ok(None),
            };
            let packages = db.get_packages_for_app(app.app_id)?;
            let binaries = db.get_binaries_for_app(app.app_id)?;
            let permissions = db.get_permissions_for_app(app.app_id)?;
            let anti_features = db.get_anti_features_for_app(app.app_id)?;
            let trust = compute_app_trust_assessment(&app, &packages, &permissions, &anti_features);

            Ok(Some(AppDetailDto {
                app,
                packages,
                binaries,
                permissions,
                anti_features,
                trust,
            }))
        })
    }

    /// Fetch or lazily cache `HostProfile`.
    pub async fn get_host_profile(&self) -> HostProfile {
        self.host_profile
            .get_or_init(|| async { HostProbe::detect().await })
            .await
            .clone()
    }

    /// Enqueue a new transaction plan via `TxExecutor` into `state.db::tx_journal`.
    pub fn enqueue_plan(&self, backend: &str, op: &str, targets_json: &str) -> Result<String> {
        let tx = self
            .executor
            .enqueue(EnqueueRequest::simple(backend, op, targets_json))?;
        Ok(tx.tx_id)
    }

    /// Cancel an active/queued transaction via `TxExecutor` enforcing phase-aware safety.
    pub fn cancel_tx(&self, tx_id: &str) -> Result<(bool, String)> {
        self.executor.cancel(tx_id)
    }

    /// Pause a queued or cancellable active transaction via `TxExecutor`.
    pub fn pause_tx(&self, tx_id: &str) -> Result<(bool, String)> {
        self.executor.pause(tx_id)
    }

    /// Resume a paused or interrupted-recoverable transaction via `TxExecutor`.
    pub fn resume_tx(&self, tx_id: &str) -> Result<(bool, String)> {
        self.executor.resume(tx_id)
    }

    /// Atomically reorder pending transactions in `StateDb`.
    pub fn reorder_queue(&self, tx_ids: &[String]) -> Result<bool> {
        self.executor.reorder_queue(tx_ids)
    }

    /// Resolve a pending interactive prompt (`PromptRequired`).
    pub fn respond_prompt(&self, prompt_id: &str, response_json: &str) -> bool {
        self.executor.respond_prompt(prompt_id, response_json)
    }

    pub fn list_queue(&self) -> Result<Vec<TxRecord>> {
        self.executor.list_queue(100)
    }

    /// Plan or execute the 6-phase zero-data-loss Flatpak source migration.
    pub async fn migrate_flatpak_source(
        &self,
        canonical_id: &str,
        from_remote: &str,
        to_remote: &str,
        scope: &str,
        dry_run: bool,
    ) -> Result<MigrateFlatpakResult> {
        let _job = self.idle.start_job();
        let target_id = canonical_id.trim();
        let from_rem = from_remote.trim();
        let to_rem = to_remote.trim();
        if target_id.is_empty() || from_rem.is_empty() || to_rem.is_empty() {
            bail!("canonical_id, from_remote, and to_remote must be non-empty");
        }
        let install_scope = InstallScope::parse_str(scope.trim());
        let fp = self.flatpak_backend();

        // Detect case-only / source ID mismatch (e.g. `org.mozilla.Firefox` vs `org.mozilla.firefox`).
        let from_app_id = fp
            .list_installed_refs(false)
            .ok()
            .and_then(|refs| {
                refs.into_iter().find(|r| {
                    r.scope == install_scope
                        && (r.app_id == target_id || r.app_id.eq_ignore_ascii_case(target_id))
                        && (r.origin == from_rem || r.origin == "unknown")
                })
            })
            .map(|r| r.app_id)
            .unwrap_or_else(|| target_id.to_string());

        let plan = fp.plan_migration(
            &from_app_id,
            from_rem,
            target_id,
            to_rem,
            None,
            None,
            install_scope,
        )?;

        if dry_run {
            return Ok(MigrateFlatpakResult {
                dry_run: true,
                tx_id: plan.tx_id.clone(),
                plan,
                outcome: None,
            });
        }

        // Acquire per-scope Flatpak domain lock so migration never races with other Flatpak txs.
        let domain = LockDomain::for_backend_and_scope("flatpak", install_scope);
        let _permit = self.executor.acquire_domain_permit(domain).await?;
        let now = jiff::Timestamp::now().as_second();
        let tx_id = plan.tx_id.clone();

        {
            let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
            let _ = db.enqueue_tx(&TxRecord {
                tx_id: tx_id.clone(),
                created_at: now,
                updated_at: now,
                priority: crate::executor::priority::INTERACTIVE,
                state: TxState::Committing,
                phase_cancellable: false,
                backend: "flatpak".to_string(),
                operation: "migrate".to_string(),
                scope: install_scope,
                lane: UpdateLane::Lane1Live,
                targets_json: serde_json::json!({
                    "canonical_id": target_id,
                    "from_app_id": from_app_id,
                    "from_remote": from_rem,
                    "to_remote": to_rem,
                })
                .to_string(),
                resolved_plan_json: serde_json::to_string(&plan).ok(),
                pre_snapshot_ref: Some(plan.snapshot_dir.display().to_string()),
                progress_pct: 10.0,
                bytes_done: 0,
                bytes_total: plan.source_data_bytes as i64,
                retry_count: 0,
                error_code: None,
                error_detail: None,
                boot_id: self.boot_id.clone(),
            });
        }
        self.executor.emit_state_changed(
            &tx_id,
            TxState::Committing,
            "migrating",
            10.0,
            0,
            plan.source_data_bytes as i64,
            &format!("migrating {from_app_id} ({from_rem}) -> {target_id} ({to_rem})"),
        );

        let exec_res = fp
            .execute_migration(
                &plan,
                &MigrationExecOptions {
                    acknowledge_downgrade_risk: false,
                    allow_while_running: false,
                    dry_run: false,
                },
            )
            .await;

        let end_now = jiff::Timestamp::now().as_second();
        match exec_res {
            Ok(outcome) => {
                let final_state = if outcome.succeeded {
                    TxState::Committed
                } else {
                    TxState::Failed
                };
                {
                    let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
                    let _ = db.update_tx_state(
                        &tx_id,
                        final_state,
                        false,
                        100.0,
                        plan.source_data_bytes as i64,
                        plan.source_data_bytes as i64,
                        if outcome.succeeded {
                            None
                        } else {
                            Some("MIGRATION_FAILED")
                        },
                        Some(&outcome.summary),
                        end_now,
                    );
                    let _ = db.record_tx_step(&TxStepRecord {
                        step_id: 0,
                        tx_id: tx_id.clone(),
                        seq: 1,
                        step_kind: "migration_complete".to_string(),
                        state: final_state.as_str().to_string(),
                        checkpoint_json: serde_json::to_string(&outcome).ok(),
                        updated_at: end_now,
                    });
                }
                self.executor.emit_state_changed(
                    &tx_id,
                    final_state,
                    final_state.as_str(),
                    100.0,
                    plan.source_data_bytes as i64,
                    plan.source_data_bytes as i64,
                    &outcome.summary,
                );
                Ok(MigrateFlatpakResult {
                    dry_run: false,
                    tx_id,
                    plan,
                    outcome: Some(outcome),
                })
            }
            Err(err) => {
                let msg = err.to_string();
                {
                    let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
                    let _ = db.update_tx_state(
                        &tx_id,
                        TxState::Failed,
                        false,
                        0.0,
                        0,
                        plan.source_data_bytes as i64,
                        Some("MIGRATION_ERROR"),
                        Some(&msg),
                        end_now,
                    );
                }
                self.executor.emit_state_changed(
                    &tx_id,
                    TxState::Failed,
                    "failed",
                    0.0,
                    0,
                    plan.source_data_bytes as i64,
                    &msg,
                );
                Err(err)
            }
        }
    }

    /// Collect unified transaction, DNF5 history, Flatpak snapshot, auto-mask, and boot
    /// coordination history for `dev.boreal.Store1.Recovery.ListHistory`.
    pub async fn list_history(&self, limit: u32) -> Result<RecoveryHistoryDto> {
        let _job = self.idle.start_job();
        let lim = if limit == 0 { 50 } else { limit as usize };

        let (boreald_transactions, auto_masks, boot_coordination) = {
            let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
            (
                db.list_transactions(lim)?,
                db.list_auto_masks()?,
                db.list_boot_coordination()?,
            )
        };

        let flatpak_snapshots = self
            .flatpak_backend()
            .list_snapshots(None)
            .unwrap_or_default();

        let host = self.get_host_profile().await;
        let dnf5_history = if host.mode == HostMode::MutableFedora && host.has_dnf5daemon {
            Dnf5Backend::new()
                .list_history_entries(lim)
                .await
                .unwrap_or_else(|err| {
                    debug!(error = %err, "ListHistory: dnf5 list_history_entries unavailable");
                    Vec::new()
                })
        } else {
            Vec::new()
        };

        let helper_available = self.helper.is_available().await;

        Ok(RecoveryHistoryDto {
            boreald_transactions,
            dnf5_history,
            flatpak_snapshots,
            auto_masks,
            boot_coordination,
            helper_available,
        })
    }

    /// Produce a dry-run undo/rollback plan across DNF5, Flatpak, or Atomic (`bootc`/`rpm-ostree`).
    pub async fn plan_undo(&self, backend: &str, tx_ref: &str) -> Result<UndoPlanDto> {
        let _job = self.idle.start_job();
        let b_clean = backend.trim().to_ascii_lowercase();
        let ref_clean = tx_ref.trim();
        if b_clean.is_empty() || ref_clean.is_empty() {
            bail!("backend and tx_ref must be non-empty");
        }
        let helper_available = self.helper.is_available().await;

        match b_clean.as_str() {
            "dnf5" | "rpm" => {
                let tx_id = ref_clean
                    .parse::<u64>()
                    .with_context(|| format!("invalid DNF5 history tx_ref '{ref_clean}'"))?;
                let undo_plan = if helper_available {
                    match self.helper.dnf_history_undo_plan(tx_id).await {
                        Ok(hp) => hp.to_undo_plan(),
                        Err(err) => {
                            debug!(error = %err, "helper DnfHistoryUndoPlan failed; falling back to local dnf5 --assumeno");
                            Dnf5Backend::new().plan_undo(tx_id).await?
                        }
                    }
                } else {
                    Dnf5Backend::new().plan_undo(tx_id).await?
                };
                let feasible = matches!(
                    undo_plan.feasibility,
                    boreal_backends::traits::UndoFeasibility::FeasibleClean
                        | boreal_backends::traits::UndoFeasibility::FeasibleWithRemovals
                );
                Ok(UndoPlanDto {
                    backend: "dnf5".to_string(),
                    tx_ref: ref_clean.to_string(),
                    feasible,
                    helper_required: true,
                    helper_available,
                    summary: undo_plan.summary.clone(),
                    dnf_undo_plan: Some(undo_plan),
                    details: serde_json::json!({ "history_id": tx_id }),
                })
            }
            "flatpak" => {
                let fp = self.flatpak_backend();
                let snapshots = fp.list_snapshots(Some(ref_clean)).unwrap_or_default();
                let installed = fp
                    .list_installed_refs(false)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|r| r.app_id == ref_clean);
                let remotes = fp.list_remotes_sync().unwrap_or_default();
                let is_oci = installed.as_ref().is_some_and(|inst| {
                    remotes
                        .iter()
                        .any(|r| r.id == inst.origin && r.scope == inst.scope && r.is_oci)
                });
                let auto_mask = {
                    let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
                    db.get_auto_mask("flatpak", ref_clean).ok().flatten()
                };

                let (feasible, summary) = if is_oci && snapshots.is_empty() {
                    (
                        false,
                        format!(
                            "Flatpak '{ref_clean}' is installed from an OCI remote without OSTree commit history and has no saved data snapshots; migrate to Flathub for full rollback."
                        ),
                    )
                } else if is_oci {
                    (
                        true,
                        format!(
                            "OCI remote lacks OSTree commit history for '{ref_clean}', but {} local data snapshot(s) are available for restore.",
                            snapshots.len()
                        ),
                    )
                } else {
                    (
                        installed.is_some() || !snapshots.is_empty(),
                        format!(
                            "Flatpak '{ref_clean}' supports OSTree commit rollback and has {} local data snapshot(s).",
                            snapshots.len()
                        ),
                    )
                };

                Ok(UndoPlanDto {
                    backend: "flatpak".to_string(),
                    tx_ref: ref_clean.to_string(),
                    feasible,
                    helper_required: false,
                    helper_available,
                    summary,
                    dnf_undo_plan: None,
                    details: serde_json::json!({
                        "installed": installed,
                        "is_oci_remote": is_oci,
                        "snapshots_count": snapshots.len(),
                        "snapshots": snapshots,
                        "auto_mask": auto_mask,
                    }),
                })
            }
            "bootc" | "atomic" | "rpm-ostree" | "rpm_ostree" => {
                let prefer_bootc = b_clean != "rpm-ostree" && b_clean != "rpm_ostree";
                let status = AtomicBackend::new(prefer_bootc).status().await.ok();
                let has_rollback = status
                    .as_ref()
                    .and_then(|s| s.rollback.as_ref())
                    .is_some_and(|r| !r.incompatible);
                let feasible = has_rollback && (!prefer_bootc || helper_available);
                let summary = if has_rollback {
                    if prefer_bootc && !helper_available {
                        "Rollback deployment detected, but dev.boreal.Helper1 is unavailable to invoke BootcRollback."
                            .to_string()
                    } else {
                        "Rollback deployment available and eligible for next-boot rollback."
                            .to_string()
                    }
                } else {
                    "No compatible rollback deployment is currently available on this host."
                        .to_string()
                };
                Ok(UndoPlanDto {
                    backend: b_clean,
                    tx_ref: ref_clean.to_string(),
                    feasible,
                    helper_required: prefer_bootc,
                    helper_available,
                    summary,
                    dnf_undo_plan: None,
                    details: serde_json::json!({ "deployment_status": status }),
                })
            }
            other => bail!("unsupported backend '{other}' for PlanUndo"),
        }
    }

    /// Cleanly checkpoint `state.db` WAL before exit-on-idle or signal shutdown.
    pub fn checkpoint_state_db(&self) {
        let db = self.state_db.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(err) = db
            .connection()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        {
            warn!(error = %err, "failed to checkpoint state.db WAL on shutdown");
        } else {
            debug!("checkpointed state.db WAL cleanly");
        }
    }

    fn flatpak_backend(&self) -> FlatpakBackend {
        match &self.flatpak_paths {
            Some(p) => FlatpakBackend::with_paths(p.clone()),
            None => FlatpakBackend::new(),
        }
    }
}

// ============================================================================
// D-Bus Interface 1: `dev.boreal.Store1.Catalog`
// ============================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PartialSearchFilters {
    verified_only: bool,
    strict_sandbox_only: bool,
    wayland_only: bool,
    foss_only: bool,
    zero_anti_features: bool,
    installed_only: bool,
    cli_only: bool,
    include_libraries: bool,
    source_origin: Option<String>,
    category: Option<String>,
    limit: usize,
}

impl From<PartialSearchFilters> for SearchFilters {
    fn from(p: PartialSearchFilters) -> Self {
        Self {
            verified_only: p.verified_only,
            strict_sandbox_only: p.strict_sandbox_only,
            wayland_only: p.wayland_only,
            foss_only: p.foss_only,
            zero_anti_features: p.zero_anti_features,
            installed_only: p.installed_only,
            cli_only: p.cli_only,
            include_libraries: p.include_libraries,
            source_origin: p.source_origin,
            category: p.category,
            limit: p.limit,
        }
    }
}

pub struct CatalogInterface {
    state: Arc<DaemonState>,
}

impl CatalogInterface {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "dev.boreal.Store1.Catalog")]
impl CatalogInterface {
    #[zbus(name = "GetHostProfile")]
    async fn get_host_profile(&self) -> fdo::Result<String> {
        self.state.idle.touch();
        let profile = self.state.get_host_profile().await;
        serde_json::to_string(&profile).map_err(fdo_err)
    }

    #[zbus(name = "Search")]
    async fn search(&self, query: &str, filters_json: &str) -> fdo::Result<String> {
        self.state.idle.touch();
        let filters: SearchFilters = if filters_json.trim().is_empty() {
            SearchFilters::default()
        } else {
            serde_json::from_str::<PartialSearchFilters>(filters_json)
                .map(Into::into)
                .map_err(|e| fdo::Error::InvalidArgs(format!("invalid filters_json: {e}")))?
        };
        let hits = self.state.search_hits(query, &filters).map_err(fdo_err)?;
        serde_json::to_string(&hits).map_err(fdo_err)
    }

    #[zbus(name = "GetApp")]
    async fn get_app(&self, canonical_id: &str) -> fdo::Result<String> {
        self.state.idle.touch();
        let detail = self
            .state
            .get_app_detail(canonical_id)
            .map_err(fdo_err)?
            .ok_or_else(|| fdo::Error::Failed(format!("app '{canonical_id}' not found")))?;
        serde_json::to_string(&detail).map_err(fdo_err)
    }

    #[zbus(name = "CatalogStats")]
    async fn catalog_stats(&self) -> fdo::Result<String> {
        self.state.idle.touch();
        let stats = self
            .state
            .with_catalog(|db| Ok(db.catalog_stats()?))
            .unwrap_or_default();
        serde_json::to_string(&stats).map_err(fdo_err)
    }

    #[zbus(name = "TriggerSync")]
    async fn trigger_sync(
        &self,
        force: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<String> {
        let _job = self.state.idle.start_job();
        let cfg = SyncConfig {
            paths: self.state.paths.clone(),
            data_dir: self.state.data_dir.clone(),
            force,
            notify_daemon: false,
            ..SyncConfig::default()
        };
        let summary = run_sync(cfg).await.map_err(fdo_err)?;
        if !summary.skipped_unchanged && summary.generation > 0 {
            self.state.reload_catalog();
            let _ = Self::catalog_updated(&emitter, summary.generation).await;
        }
        serde_json::to_string(&summary).map_err(fdo_err)
    }

    #[zbus(name = "NotifyCatalogUpdated")]
    async fn notify_catalog_updated(
        &self,
        gen_num: u64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.state.idle.touch();
        let loaded = self.state.reload_catalog().unwrap_or(gen_num);
        let _ = Self::catalog_updated(&emitter, loaded).await;
        Ok(())
    }

    #[zbus(signal, name = "CatalogUpdated")]
    async fn catalog_updated(emitter: &SignalEmitter<'_>, generation: u64) -> zbus::Result<()>;
}

// ============================================================================
// D-Bus Interface 2: `dev.boreal.Store1.Updates`
// ============================================================================

pub struct UpdatesInterface {
    state: Arc<DaemonState>,
}

impl UpdatesInterface {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "dev.boreal.Store1.Updates")]
impl UpdatesInterface {
    #[zbus(name = "GetUpdatePlan")]
    async fn get_update_plan(&self) -> fdo::Result<String> {
        let _job = self.state.idle.start_job();
        let host = self.state.get_host_profile().await;

        let mut items = Vec::new();
        let mut staged_offline_pending = false;

        if host.mode == HostMode::MutableFedora && host.has_dnf5daemon {
            let dnf5 = Dnf5Backend::new();
            if let Ok(status) = dnf5.offline_status().await {
                staged_offline_pending = status.pending;
            }
            match dnf5.list_upgrades().await {
                Ok(mut rpm_updates) => items.append(&mut rpm_updates),
                Err(err) => warn!(error = %err, "GetUpdatePlan: dnf5 list_upgrades failed"),
            }
        }

        if host.has_flatpak {
            let fp = self.state.flatpak_backend();
            match fp.list_updates().await {
                Ok(mut fp_updates) => items.append(&mut fp_updates),
                Err(err) => warn!(error = %err, "GetUpdatePlan: flatpak list_updates failed"),
            }
        }

        let fw_updates = if host.has_fwupd {
            FwupdBackend::new()
                .list_updates()
                .await
                .unwrap_or_else(|err| {
                    warn!(error = %err, "GetUpdatePlan: fwupd list_updates failed");
                    Vec::new()
                })
        } else {
            Vec::new()
        };

        let tpm2_luks = detect_tpm2_luks_host();
        let plan = TwoLaneClassifier::new().classify_with_firmware(
            &items,
            &fw_updates,
            staged_offline_pending,
            tpm2_luks,
        );
        serde_json::to_string(&plan).map_err(fdo_err)
    }

    #[zbus(name = "GetCoexistenceStatus")]
    async fn get_coexistence_status(&self) -> fdo::Result<String> {
        self.state.idle.touch();
        let status = CoexistenceManager::new().inspect();
        serde_json::to_string(&status).map_err(fdo_err)
    }

    #[zbus(name = "HelperAvailable")]
    async fn helper_available(&self) -> fdo::Result<bool> {
        self.state.idle.touch();
        Ok(self.state.helper.is_available().await)
    }
}

// ============================================================================
// D-Bus Interface 3: `dev.boreal.Store1.Transactions`
// ============================================================================

mod transactions_iface {
    #![allow(clippy::too_many_arguments)]

    use super::{DaemonState, fdo_err};
    use std::sync::Arc;
    use zbus::fdo;
    use zbus::object_server::SignalEmitter;

    pub struct TransactionsInterface {
        state: Arc<DaemonState>,
    }

    impl TransactionsInterface {
        pub fn new(state: Arc<DaemonState>) -> Self {
            Self { state }
        }
    }

    #[zbus::interface(name = "dev.boreal.Store1.Transactions")]
    impl TransactionsInterface {
        #[zbus(name = "ListQueue")]
        pub(crate) async fn list_queue(&self) -> fdo::Result<String> {
            self.state.idle.touch();
            let queue = self.state.list_queue().map_err(fdo_err)?;
            serde_json::to_string(&queue).map_err(fdo_err)
        }

        #[zbus(name = "Plan")]
        pub(crate) async fn plan(&self, op_kind: &str, spec_json: &str) -> fdo::Result<String> {
            let _job = self.state.idle.start_job();
            let preview = self
                .state
                .executor
                .plan(op_kind, spec_json)
                .await
                .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
            serde_json::to_string(&preview).map_err(fdo_err)
        }

        #[zbus(name = "EnqueuePlan")]
        pub(crate) async fn enqueue_plan(
            &self,
            backend: &str,
            op: &str,
            targets_json: &str,
        ) -> fdo::Result<String> {
            self.state.idle.touch();
            self.state
                .enqueue_plan(backend, op, targets_json)
                .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
        }

        #[zbus(name = "CancelTx")]
        pub(crate) async fn cancel_tx(&self, tx_id: &str) -> fdo::Result<(bool, String)> {
            self.state.idle.touch();
            self.state.cancel_tx(tx_id).map_err(fdo_err)
        }

        #[zbus(name = "PauseTx")]
        pub(crate) async fn pause_tx(&self, tx_id: &str) -> fdo::Result<(bool, String)> {
            self.state.idle.touch();
            self.state.pause_tx(tx_id).map_err(fdo_err)
        }

        #[zbus(name = "ResumeTx")]
        pub(crate) async fn resume_tx(&self, tx_id: &str) -> fdo::Result<(bool, String)> {
            self.state.idle.touch();
            self.state.resume_tx(tx_id).map_err(fdo_err)
        }

        #[zbus(name = "ReorderQueue")]
        pub(crate) async fn reorder_queue(&self, tx_ids: Vec<String>) -> fdo::Result<bool> {
            self.state.idle.touch();
            self.state.reorder_queue(&tx_ids).map_err(fdo_err)
        }

        #[zbus(name = "RespondPrompt")]
        pub(crate) async fn respond_prompt(
            &self,
            prompt_id: &str,
            response_json: &str,
        ) -> fdo::Result<bool> {
            self.state.idle.touch();
            Ok(self.state.respond_prompt(prompt_id, response_json))
        }

        #[zbus(name = "MigrateFlatpakSource")]
        pub(crate) async fn migrate_flatpak_source(
            &self,
            canonical_id: &str,
            from_remote: &str,
            to_remote: &str,
            scope: &str,
            dry_run: bool,
        ) -> fdo::Result<String> {
            let res = self
                .state
                .migrate_flatpak_source(canonical_id, from_remote, to_remote, scope, dry_run)
                .await
                .map_err(fdo_err)?;
            serde_json::to_string(&res).map_err(fdo_err)
        }

        #[zbus(name = "HelperAvailable")]
        pub(crate) async fn helper_available(&self) -> fdo::Result<bool> {
            self.state.idle.touch();
            Ok(self.state.helper.is_available().await)
        }

        #[zbus(signal, name = "StateChanged")]
        pub async fn state_changed(
            emitter: &SignalEmitter<'_>,
            tx_id: &str,
            state: &str,
            phase: &str,
            progress_pct: f64,
            bytes_done: i64,
            bytes_total: i64,
            detail: &str,
        ) -> zbus::Result<()>;

        #[zbus(signal, name = "PromptRequired")]
        pub async fn prompt_required(
            emitter: &SignalEmitter<'_>,
            tx_id: &str,
            prompt_id: &str,
            kind: &str,
            payload_json: &str,
        ) -> zbus::Result<()>;
    }
}

pub use transactions_iface::TransactionsInterface;

// ============================================================================
// D-Bus Interface 4: `dev.boreal.Store1.Recovery`
// ============================================================================

pub struct RecoveryInterface {
    state: Arc<DaemonState>,
}

impl RecoveryInterface {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "dev.boreal.Store1.Recovery")]
impl RecoveryInterface {
    #[zbus(name = "ListHistory")]
    async fn list_history(&self, limit: u32) -> fdo::Result<String> {
        let hist = self.state.list_history(limit).await.map_err(fdo_err)?;
        serde_json::to_string(&hist).map_err(fdo_err)
    }

    #[zbus(name = "PlanUndo")]
    async fn plan_undo(&self, backend: &str, tx_ref: &str) -> fdo::Result<String> {
        let plan = self
            .state
            .plan_undo(backend, tx_ref)
            .await
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        serde_json::to_string(&plan).map_err(fdo_err)
    }

    #[zbus(name = "HelperAvailable")]
    async fn helper_available(&self) -> fdo::Result<bool> {
        self.state.idle.touch();
        Ok(self.state.helper.is_available().await)
    }
}

// ============================================================================
// D-Bus Interface 5: `dev.boreal.Store1.Permissions`
// ============================================================================

pub struct PermissionsInterface {
    state: Arc<DaemonState>,
}

impl PermissionsInterface {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "dev.boreal.Store1.Permissions")]
impl PermissionsInterface {
    #[zbus(name = "GetFlatpakOverrides")]
    async fn get_flatpak_overrides(&self, app_id: &str) -> fdo::Result<String> {
        self.state.idle.touch();
        let eff = self
            .state
            .flatpak_backend()
            .get_effective_permissions(app_id)
            .map_err(fdo_err)?;
        serde_json::to_string(&eff).map_err(fdo_err)
    }

    #[zbus(name = "ResetFlatpakOverrides")]
    async fn reset_flatpak_overrides(&self, app_id: &str) -> fdo::Result<bool> {
        self.state.idle.touch();
        self.state
            .flatpak_backend()
            .reset_user_overrides(app_id)
            .map_err(fdo_err)
    }
}

// ============================================================================
// Daemon Runner (Session D-Bus + 45s Exit-on-Idle + SIGTERM/SIGINT)
// ============================================================================

/// Start `boreald`, perform crash recovery, claim `dev.boreal.Store1` on Session D-Bus,
/// serve all interfaces + GNOME SearchProvider2 + KDE KRunner, forward live transaction
/// broadcast signals, and exit cleanly on idle or signal.
pub async fn run_daemon(config: DaemonConfig) -> Result<()> {
    let state = DaemonState::open(&config)?;
    let recovery = state.recover_on_startup()?;
    let helper_available = state.helper.is_available().await;
    info!(
        boot_id = %recovery.boot_id,
        recovered = recovery.recovered_interrupted.len(),
        staged_reboot = recovery.staged_reboot.len(),
        helper_available,
        idle_timeout_sec = config.idle_timeout_sec,
        "starting boreald session daemon"
    );

    let connection = zbus::connection::Builder::session()
        .context("failed to initialize Session D-Bus builder")?
        .name(SESSION_BUS_NAME)
        .with_context(|| format!("failed to claim D-Bus name '{SESSION_BUS_NAME}'"))?
        .serve_at(SESSION_BUS_PATH, CatalogInterface::new(Arc::clone(&state)))?
        .serve_at(SESSION_BUS_PATH, UpdatesInterface::new(Arc::clone(&state)))?
        .serve_at(
            SESSION_BUS_PATH,
            TransactionsInterface::new(Arc::clone(&state)),
        )?
        .serve_at(SESSION_BUS_PATH, RecoveryInterface::new(Arc::clone(&state)))?
        .serve_at(
            SESSION_BUS_PATH,
            PermissionsInterface::new(Arc::clone(&state)),
        )?
        .serve_at(
            SEARCH_PROVIDER_PATH,
            BorealSearchProvider2::new(Arc::clone(&state)),
        )?
        .serve_at(KRUNNER_PATH, BorealKRunnerProvider::new(Arc::clone(&state)))?
        .build()
        .await
        .context("failed to build Session D-Bus connection for boreald")?;

    // Spawn live D-Bus signal forwarder from TxExecutor broadcast channel.
    let forwarder_cancel = CancellationToken::new();
    let forwarder_handle = spawn_tx_signal_forwarder(
        connection.clone(),
        state.executor.subscribe(),
        forwarder_cancel.clone(),
    );

    // Enable automatic multi-domain transaction dispatch now that D-Bus interfaces are live.
    state.executor.set_auto_dispatch(true);

    info!(
        bus_name = SESSION_BUS_NAME,
        object_path = SESSION_BUS_PATH,
        search_provider = SEARCH_PROVIDER_PATH,
        krunner = KRUNNER_PATH,
        "boreald active on Session D-Bus"
    );

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("failed to register SIGTERM handler")?;

    tokio::select! {
        _ = state.idle.wait_until_idle() => {
            info!(
                idle_timeout_sec = config.idle_timeout_sec,
                "boreald idle timeout reached with zero active jobs; exiting cleanly"
            );
        }
        _ = tokio::signal::ctrl_c() => {
            info!("received SIGINT; shutting down boreald cleanly");
        }
        _ = sigterm.recv() => {
            info!("received SIGTERM; shutting down boreald cleanly");
        }
    }

    forwarder_cancel.cancel();
    let _ = forwarder_handle.await;
    drop(connection);
    state.checkpoint_state_db();
    Ok(())
}

/// Spawn a task forwarding [`TxBroadcastEvent`] items onto `dev.boreal.Store1.Transactions` signals.
pub fn spawn_tx_signal_forwarder(
    connection: zbus::Connection,
    mut rx: tokio::sync::broadcast::Receiver<TxBroadcastEvent>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                ev = rx.recv() => {
                    match ev {
                        Ok(event) => emit_tx_broadcast_event(&connection, event).await,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "transaction D-Bus signal forwarder lagged");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

async fn emit_tx_broadcast_event(connection: &zbus::Connection, event: TxBroadcastEvent) {
    let Ok(iface_ref) = connection
        .object_server()
        .interface::<_, TransactionsInterface>(SESSION_BUS_PATH)
        .await
    else {
        return;
    };
    let emitter = iface_ref.signal_emitter();
    match event {
        TxBroadcastEvent::StateChanged {
            tx_id,
            state,
            phase,
            progress_pct,
            bytes_done,
            bytes_total,
            detail,
        } => {
            if let Err(err) = TransactionsInterface::state_changed(
                emitter,
                &tx_id,
                &state,
                &phase,
                progress_pct,
                bytes_done,
                bytes_total,
                &detail,
            )
            .await
            {
                debug!(error = %err, %tx_id, "failed to emit Transactions.StateChanged signal");
            }
        }
        TxBroadcastEvent::PromptRequired {
            tx_id,
            prompt_id,
            kind,
            payload_json,
        } => {
            if let Err(err) = TransactionsInterface::prompt_required(
                emitter,
                &tx_id,
                &prompt_id,
                &kind,
                &payload_json,
            )
            .await
            {
                debug!(error = %err, %tx_id, %prompt_id, "failed to emit Transactions.PromptRequired signal");
            }
        }
    }
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn fdo_err(err: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(err.to_string())
}

fn read_boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown-boot".to_string())
}

fn current_symlink_generation(paths: &BorealPaths) -> Option<u64> {
    let target = std::fs::read_link(paths.catalog_current()).ok()?;
    let name = target.file_name()?.to_str()?;
    let rest = name.strip_prefix("catalog.g")?.strip_suffix(".db")?;
    rest.parse::<u64>().ok()
}

fn compute_app_trust_assessment(
    app: &AppRecord,
    packages: &[PackageRecord],
    permissions: &[PermissionEntry],
    anti_features: &[AntiFeature],
) -> TrustAssessment {
    let primary_pkg = packages
        .iter()
        .find(|p| p.is_installed)
        .or_else(|| packages.first());

    let source_kind = primary_pkg
        .map(|p| p.source_kind)
        .unwrap_or(SourceKind::Rpm);
    let origin = primary_pkg.map(|p| p.origin.as_str()).unwrap_or("fedora");
    let flatpak_eol = primary_pkg.and_then(|p| p.flatpak_eol.as_deref());
    let is_flathub_verified = source_kind == SourceKind::Flatpak && app.is_verified;

    let mut assessment = assess_trust(&TrustInput {
        source_kind,
        app_kind: app.app_kind,
        provenance: ProvenanceInput {
            source_kind: Some(source_kind),
            origin,
            license_spdx: app.license_spdx.as_deref(),
            is_gpg_signed: true,
            signed_by_fedora_key: matches!(
                origin.to_ascii_lowercase().as_str(),
                "fedora" | "updates" | "updates-testing" | "fedora-cisco-openh264"
            ),
            flathub_verified: is_flathub_verified,
            flathub_verify_method: app.verify_method.as_deref(),
            flathub_verify_detail: app.verify_detail.as_deref(),
            has_build_log_url: is_flathub_verified,
            has_public_manifest: origin.eq_ignore_ascii_case("flathub"),
            ..Default::default()
        },
        static_perms: permissions,
        portals: &[],
        anti_features: AntiFeatureInput {
            source_kind: Some(source_kind),
            license_spdx: app.license_spdx.as_deref(),
            flatpak_eol,
            has_security_update: app.has_security_update,
            overlay_anti_features: anti_features,
            ..Default::default()
        },
        wayland: WaylandFitInput {
            app_kind: Some(app.app_kind),
            static_perms: permissions,
            ..Default::default()
        },
        has_root_install_scripts: source_kind == SourceKind::Rpm,
    });

    // Preserve catalog's canonical trust tier if stronger/more richly evidenced during sync.
    assessment.provenance = app.trust_tier;
    assessment.is_foss = app.is_foss;
    if !anti_features.is_empty() {
        for af in anti_features {
            if !assessment.anti_features.iter().any(|e| e.code == af.code) {
                assessment.anti_features.push(af.clone());
            }
        }
    }
    assessment
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn idle_tracker_blocks_while_job_active_and_exits_after_timeout() {
        let tracker = Arc::new(IdleTracker::new(Duration::from_millis(80)));
        assert_eq!(tracker.active_jobs(), 0);

        let guard = tracker.start_job();
        assert_eq!(tracker.active_jobs(), 1);

        let waiter_tracker = Arc::clone(&tracker);
        let waiter = tokio::spawn(async move {
            waiter_tracker.wait_until_idle().await;
        });

        // Wait longer than timeout while job is active: must NOT exit!
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !waiter.is_finished(),
            "idle tracker must not exit while active_jobs > 0"
        );
        assert!(!tracker.should_exit_at(Instant::now()));

        // Drop active job guard -> resets timer, then exits after ~80ms.
        drop(guard);
        assert_eq!(tracker.active_jobs(), 0);
        tokio::time::timeout(Duration::from_millis(400), waiter)
            .await
            .expect("idle tracker did not exit after timeout")
            .unwrap();
    }

    #[test]
    fn startup_crash_recovery_and_transaction_queue_cancel_rules() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let cfg = DaemonConfig {
            paths: paths.clone(),
            data_dir: None,
            idle_timeout_sec: 45,
            prompt_timeout_sec: 120,
        };

        // Seed an interrupted mid-flight tx & a staged-reboot tx in state.db before daemon startup.
        {
            let db = StateDb::open(&paths).unwrap();
            let now = jiff::Timestamp::now().as_second();
            db.enqueue_tx(&TxRecord {
                tx_id: "tx-interrupted".to_string(),
                created_at: now - 60,
                updated_at: now - 30,
                priority: 20,
                state: TxState::Downloading,
                phase_cancellable: true,
                backend: "dnf5".to_string(),
                operation: "install".to_string(),
                scope: InstallScope::System,
                lane: UpdateLane::Lane1Live,
                targets_json: "[\"ripgrep\"]".to_string(),
                resolved_plan_json: None,
                pre_snapshot_ref: None,
                progress_pct: 40.0,
                bytes_done: 1024,
                bytes_total: 2048,
                retry_count: 0,
                error_code: None,
                error_detail: None,
                boot_id: "prior-boot-id".to_string(),
            })
            .unwrap();

            db.enqueue_tx(&TxRecord {
                tx_id: "tx-staged".to_string(),
                created_at: now - 120,
                updated_at: now - 100,
                priority: 20,
                state: TxState::StagedReboot,
                phase_cancellable: false,
                backend: "dnf5".to_string(),
                operation: "offline_upgrade".to_string(),
                scope: InstallScope::System,
                lane: UpdateLane::Lane2OfflineReboot,
                targets_json: "[]".to_string(),
                resolved_plan_json: None,
                pre_snapshot_ref: None,
                progress_pct: 100.0,
                bytes_done: 0,
                bytes_total: 0,
                retry_count: 0,
                error_code: None,
                error_detail: None,
                boot_id: "prior-boot-id".to_string(),
            })
            .unwrap();
        }

        let state = DaemonState::open(&cfg).unwrap();
        let report = state.recover_on_startup().unwrap();
        assert_eq!(report.recovered_interrupted.len(), 1);
        assert_eq!(report.recovered_interrupted[0].tx_id, "tx-interrupted");
        assert_eq!(
            report.recovered_interrupted[0].state,
            TxState::InterruptedRecoverable
        );
        assert_eq!(report.staged_reboot.len(), 1);
        assert_eq!(report.staged_reboot[0].tx_id, "tx-staged");

        // Enqueue a fresh plan and cancel it cleanly.
        let new_id = state
            .enqueue_plan("flatpak", "install", "[\"org.mozilla.firefox\"]")
            .unwrap();
        let (ok, msg) = state.cancel_tx(&new_id).unwrap();
        assert!(ok, "expected cancel to succeed: {msg}");

        // Canceling again must report false (already terminal).
        let (ok2, _) = state.cancel_tx(&new_id).unwrap();
        assert!(!ok2);

        // Canceling non-cancellable staged tx must be refused cleanly.
        let (ok_staged, reason) = state.cancel_tx("tx-staged").unwrap();
        assert!(!ok_staged);
        assert!(reason.contains("non-cancellable"));

        // Invalid targets_json must be rejected.
        assert!(state.enqueue_plan("dnf5", "install", "{not-json").is_err());

        // Clean WAL checkpoint on shutdown.
        state.checkpoint_state_db();
    }

    #[tokio::test]
    async fn daemon_interfaces_and_search_providers_end_to_end() {
        use crate::search_providers::{BorealKRunnerProvider, BorealSearchProvider2};
        use boreal_core::{
            AppKind, AppRecord, BinaryRecord, CatalogBuilder, PackageRecord, TrustTier,
            normalize_search_key, source_bits,
        };

        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path().join("boreal"));
        let fp_paths = FlatpakPaths::from_root(tmp.path().join("flatpak"));

        // Seed a minimal Flatpak app + user override inside isolated TempDir.
        let active_dir = fp_paths
            .system_root
            .join("app/org.mozilla.firefox/x86_64/stable/active");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::write(
            active_dir.join("metadata"),
            "[Application]\nname=org.mozilla.firefox\nruntime=org.freedesktop.Platform/x86_64/24.08\n\n[Context]\nshared=network;ipc;\nsockets=wayland;fallback-x11;pulseaudio;\n",
        )
        .unwrap();
        let user_ov_dir = fp_paths.user_root.join("overrides");
        std::fs::create_dir_all(&user_ov_dir).unwrap();
        std::fs::write(
            user_ov_dir.join("org.mozilla.firefox"),
            "[Context]\nfilesystems=xdg-download;\n",
        )
        .unwrap();

        // Seed a catalog generation with Firefox + ripgrep.
        let mut builder = CatalogBuilder::begin(&paths).unwrap();
        let ff_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: "org.mozilla.firefox".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Firefox".to_string(),
                name_norm: normalize_search_key("Firefox"),
                name_en: "Firefox".to_string(),
                summary: "Fast Web Browser".to_string(),
                summary_en: "Fast Web Browser".to_string(),
                description_md: Some("Open-source web browser.".to_string()),
                developer_name: Some("Mozilla".to_string()),
                homepage_url: Some("https://mozilla.org".to_string()),
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("MPL-2.0".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: Some("website".to_string()),
                verify_detail: Some("mozilla.org".to_string()),
                source_mask: source_bits::FLATPAK_FLATHUB,
                installed_mask: source_bits::FLATPAK_FLATHUB,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: Some("#e66000".to_string()),
                screenshots: Vec::new(),
                categories: vec!["Network".to_string()],
                keywords: vec!["browser".to_string()],
                oars_rating_json: None,
                popularity_score: 95.0,
                desktop_id: Some("org.mozilla.firefox.desktop".to_string()),
                aliases: vec!["firefox".to_string()],
                updated_at: 1_760_000_000,
            })
            .unwrap();
        builder
            .insert_package(&PackageRecord {
                package_id: 0,
                app_id: ff_id,
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                pkg_name: "org.mozilla.firefox".to_string(),
                pkg_name_norm: "org.mozilla.firefox".to_string(),
                arch: "x86_64".to_string(),
                scope: InstallScope::System,
                branch: "stable".to_string(),
                ref_string: "app/org.mozilla.firefox/x86_64/stable".to_string(),
                is_installed: true,
                installed_evr: Some("138.0".to_string()),
                available_evr: Some("138.0".to_string()),
                has_update: false,
                install_reason: "user".to_string(),
                download_bytes: 0,
                install_bytes: 0,
                license_spdx: Some("MPL-2.0".to_string()),
                summary: "Fast Web Browser".to_string(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: None,
                flatpak_eol: None,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            })
            .unwrap();

        let rg_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: "ripgrep".to_string(),
                app_kind: AppKind::CliCurated,
                display_name: "ripgrep".to_string(),
                name_norm: "ripgrep".to_string(),
                name_en: "ripgrep".to_string(),
                summary: "Fast recursive regex search".to_string(),
                summary_en: "Fast recursive regex search".to_string(),
                description_md: None,
                developer_name: None,
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("MIT".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: Some("fedora_koji_gpg".to_string()),
                verify_detail: Some("fedora".to_string()),
                source_mask: source_bits::RPM_FEDORA,
                installed_mask: 0,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: Vec::new(),
                categories: vec!["CLI".to_string()],
                keywords: vec!["grep".to_string(), "rg".to_string()],
                oars_rating_json: None,
                popularity_score: 92.0,
                desktop_id: None,
                aliases: vec!["rg".to_string()],
                updated_at: 1_760_000_000,
            })
            .unwrap();
        let rg_pkg = builder
            .insert_package(&PackageRecord {
                package_id: 0,
                app_id: rg_id,
                source_kind: SourceKind::Rpm,
                origin: "fedora".to_string(),
                pkg_name: "ripgrep".to_string(),
                pkg_name_norm: "ripgrep".to_string(),
                arch: "x86_64".to_string(),
                scope: InstallScope::System,
                branch: String::new(),
                ref_string: "ripgrep-14.1.0-1.fc45.x86_64".to_string(),
                is_installed: false,
                installed_evr: None,
                available_evr: Some("14.1.0-1.fc45".to_string()),
                has_update: false,
                install_reason: "unknown".to_string(),
                download_bytes: 0,
                install_bytes: 0,
                license_spdx: Some("MIT".to_string()),
                summary: "Fast recursive regex search".to_string(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: None,
                flatpak_eol: None,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            })
            .unwrap();
        builder
            .insert_binary(&BinaryRecord {
                bin_name: "rg".to_string(),
                full_path: "/usr/bin/rg".to_string(),
                package_id: rg_pkg,
                app_id: rg_id,
                is_primary: true,
            })
            .unwrap();
        builder.finish().unwrap();

        let cfg = DaemonConfig {
            paths: paths.clone(),
            data_dir: None,
            idle_timeout_sec: 45,
            prompt_timeout_sec: 120,
        };
        let state = DaemonState::open_with_flatpak_paths(&cfg, Some(fp_paths)).unwrap();

        // 1. CatalogInterface: Search, GetApp, CatalogStats
        let catalog = CatalogInterface::new(Arc::clone(&state));
        let search_json = catalog.search("rg", "{}").await.unwrap();
        let hits: Vec<SearchHit> = serde_json::from_str(&search_json).unwrap();
        assert_eq!(hits[0].canonical_id, "ripgrep");

        let app_json = catalog.get_app("org.mozilla.firefox").await.unwrap();
        let detail: AppDetailDto = serde_json::from_str(&app_json).unwrap();
        assert_eq!(detail.app.display_name, "Firefox");
        assert_eq!(detail.packages.len(), 1);
        assert_eq!(
            detail.trust.provenance,
            TrustTier::Tier1OfficialOrVerifiedFoss
        );

        let stats_json = catalog.catalog_stats().await.unwrap();
        let stats: boreal_core::CatalogStats = serde_json::from_str(&stats_json).unwrap();
        assert_eq!(stats.apps_count, 2);
        assert_eq!(stats.binaries_count, 1);

        // 2. UpdatesInterface: GetCoexistenceStatus
        let updates = UpdatesInterface::new(Arc::clone(&state));
        let coex_json = updates.get_coexistence_status().await.unwrap();
        assert!(coex_json.contains("system_update_symlink"));

        // 3. TransactionsInterface: EnqueuePlan, ListQueue, CancelTx
        let txs = TransactionsInterface::new(Arc::clone(&state));
        let tx_id = txs
            .enqueue_plan("dnf5", "install", "[\"ripgrep\"]")
            .await
            .unwrap();
        let q_json = txs.list_queue().await.unwrap();
        assert!(q_json.contains(&tx_id));
        let (canceled, _) = txs.cancel_tx(&tx_id).await.unwrap();
        assert!(canceled);

        // 4. PermissionsInterface: GetFlatpakOverrides + ResetFlatpakOverrides (isolated TempDir!)
        let perms = PermissionsInterface::new(Arc::clone(&state));
        let eff_json = perms
            .get_flatpak_overrides("org.mozilla.firefox")
            .await
            .unwrap();
        assert!(eff_json.contains("xdg-download"));
        let removed = perms
            .reset_flatpak_overrides("org.mozilla.firefox")
            .await
            .unwrap();
        assert!(removed);
        let removed_again = perms
            .reset_flatpak_overrides("org.mozilla.firefox")
            .await
            .unwrap();
        assert!(!removed_again);

        // 5. Desktop Search Providers: GNOME SearchProvider2 & KDE KRunner
        let sp2 = BorealSearchProvider2::new(Arc::clone(&state));
        let ids = sp2.get_initial_result_set(vec!["firfox".to_string()]).await;
        assert_eq!(ids, vec!["org.mozilla.firefox".to_string()]);
        let metas = sp2.get_result_metas(ids).await;
        assert_eq!(metas.len(), 1);

        let kr = BorealKRunnerProvider::new(Arc::clone(&state));
        let kmatches = kr.match_query("rg".to_string()).await;
        assert_eq!(kmatches[0].0, "ripgrep");
        assert_eq!(kmatches[0].3, 100);
        assert_eq!(kr.actions().await.len(), 2);
    }

    #[tokio::test]
    async fn transactions_recovery_and_live_dbus_signals_end_to_end() {
        use crate::executor::{PlanPreview, TxExecOutcome, TxExecutionContext, prompt_kind};
        use futures_util::StreamExt;
        use futures_util::future::BoxFuture;
        use tokio::net::UnixStream;
        use zbus::Guid;

        struct SignalTestRunner;
        impl TxRunner for SignalTestRunner {
            fn execute(
                &self,
                ctx: TxExecutionContext,
            ) -> BoxFuture<'static, Result<TxExecOutcome>> {
                Box::pin(async move {
                    let _ = ctx.update_phase(
                        TxState::Downloading,
                        "downloading",
                        true,
                        40.0,
                        400,
                        1000,
                        "fetching payload",
                    );
                    let decision = ctx
                        .request_prompt(
                            prompt_kind::REPO_KEY_IMPORT_REQUEST,
                            r#"{"key_id":"TESTKEY"}"#,
                            Duration::from_secs(5),
                        )
                        .await;
                    if decision.approved() {
                        Ok(TxExecOutcome::Committed {
                            detail: "signal test committed".to_string(),
                            bytes_total: 1000,
                        })
                    } else {
                        Ok(TxExecOutcome::Canceled {
                            detail: "prompt denied".to_string(),
                        })
                    }
                })
            }
        }

        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path().join("boreal"));
        let fp_paths = FlatpakPaths::from_root(tmp.path().join("flatpak"));
        let active_dir = fp_paths
            .user_root
            .join("app/org.mozilla.Firefox/x86_64/stable/active");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::write(
            active_dir.join("metadata"),
            "[Application]\nname=org.mozilla.Firefox\n",
        )
        .unwrap();
        let var_cfg = fp_paths.var_app_dir.join("org.mozilla.Firefox/config");
        std::fs::create_dir_all(&var_cfg).unwrap();
        std::fs::write(var_cfg.join("prefs.js"), b"user_pref(\"ok\", true);\n").unwrap();

        let cfg = DaemonConfig {
            paths,
            data_dir: None,
            idle_timeout_sec: 45,
            prompt_timeout_sec: 5,
        };
        let state = DaemonState::open_with_components(
            &cfg,
            Some(fp_paths),
            HelperClient::unavailable(),
            Arc::new(SignalTestRunner),
            Duration::from_secs(5),
            false,
        )
        .unwrap();

        // 1. Dry-run Plan + MigrateFlatpakSource + Recovery.ListHistory + Recovery.PlanUndo + HelperAvailable
        let txs = TransactionsInterface::new(Arc::clone(&state));
        let recovery = RecoveryInterface::new(Arc::clone(&state));
        let updates = UpdatesInterface::new(Arc::clone(&state));

        assert!(!txs.helper_available().await.unwrap());
        assert!(!recovery.helper_available().await.unwrap());
        assert!(!updates.helper_available().await.unwrap());

        let plan_json = txs
            .plan(
                "install",
                r#"{"backend":"flatpak","targets":["org.mozilla.firefox"],"scope":"user","remote":"flathub"}"#,
            )
            .await
            .unwrap();
        let preview: PlanPreview = serde_json::from_str(&plan_json).unwrap();
        assert_eq!(preview.backend, "flatpak");
        assert!(preview.feasible);

        let mig_json = txs
            .migrate_flatpak_source("org.mozilla.firefox", "fedora", "flathub", "user", true)
            .await
            .unwrap();
        let mig: MigrateFlatpakResult = serde_json::from_str(&mig_json).unwrap();
        assert!(mig.dry_run);
        assert!(mig.plan.case_only_mismatch);
        assert_eq!(mig.plan.from_app_id, "org.mozilla.Firefox");
        assert_eq!(mig.plan.to_app_id, "org.mozilla.firefox");

        // Pause, ReorderQueue, Resume on queued items before enabling auto-dispatch.
        let id1 = txs
            .enqueue_plan("dnf5", "install", "[\"a\"]")
            .await
            .unwrap();
        let id2 = txs
            .enqueue_plan("dnf5", "install", "[\"b\"]")
            .await
            .unwrap();
        let (p_ok, _) = txs.pause_tx(&id1).await.unwrap();
        assert!(p_ok);
        assert!(
            txs.reorder_queue(vec![id2.clone(), id1.clone()])
                .await
                .unwrap()
        );
        assert_eq!(state.executor.get_tx(&id2).unwrap().unwrap().priority, 0);
        assert_eq!(state.executor.get_tx(&id1).unwrap().unwrap().priority, 1);
        let (r_ok, _) = txs.resume_tx(&id1).await.unwrap();
        assert!(r_ok);
        let (c1, _) = txs.cancel_tx(&id1).await.unwrap();
        let (c2, _) = txs.cancel_tx(&id2).await.unwrap();
        assert!(c1 && c2);

        let hist_json = recovery.list_history(20).await.unwrap();
        let hist: RecoveryHistoryDto = serde_json::from_str(&hist_json).unwrap();
        assert!(hist.boreald_transactions.len() >= 2);
        assert!(!hist.helper_available);

        let undo_json = recovery
            .plan_undo("flatpak", "org.mozilla.Firefox")
            .await
            .unwrap();
        let undo_dto: UndoPlanDto = serde_json::from_str(&undo_json).unwrap();
        assert_eq!(undo_dto.backend, "flatpak");
        assert!(undo_dto.feasible);
        assert!(recovery.plan_undo("unknown-backend", "1").await.is_err());

        // 2. Live P2P D-Bus signal forwarding test for `StateChanged` & `PromptRequired`!
        let (sock_client, sock_server) = UnixStream::pair().unwrap();

        let server_fut = zbus::connection::Builder::unix_stream(sock_server)
            .server(Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(
                SESSION_BUS_PATH,
                TransactionsInterface::new(Arc::clone(&state)),
            )
            .unwrap()
            .serve_at(SESSION_BUS_PATH, RecoveryInterface::new(Arc::clone(&state)))
            .unwrap()
            .build();
        let client_fut = zbus::connection::Builder::unix_stream(sock_client)
            .p2p()
            .build();
        let (server_conn, client_conn) = tokio::try_join!(server_fut, client_fut).unwrap();

        let forward_cancel = CancellationToken::new();
        let forward_handle = spawn_tx_signal_forwarder(
            server_conn.clone(),
            state.executor.subscribe(),
            forward_cancel.clone(),
        );

        let tx_proxy = zbus::Proxy::new(
            &client_conn,
            SESSION_BUS_NAME,
            SESSION_BUS_PATH,
            "dev.boreal.Store1.Transactions",
        )
        .await
        .unwrap();
        let mut state_sig = tx_proxy.receive_signal("StateChanged").await.unwrap();
        let mut prompt_sig = tx_proxy.receive_signal("PromptRequired").await.unwrap();

        state.executor.set_auto_dispatch(true);
        let live_tx_id: String = tx_proxy
            .call("EnqueuePlan", &("dnf5", "install", "[\"live-sig-pkg\"]"))
            .await
            .unwrap();

        // Receive PromptRequired over real D-Bus wire and respond via RespondPrompt RPC!
        let prompt_msg = tokio::time::timeout(Duration::from_secs(3), prompt_sig.next())
            .await
            .expect("timed out waiting for PromptRequired D-Bus signal")
            .unwrap();
        let (sig_tx_id, prompt_id, kind, payload): (String, String, String, String) =
            prompt_msg.body().deserialize().unwrap();
        assert_eq!(sig_tx_id, live_tx_id);
        assert_eq!(kind, prompt_kind::REPO_KEY_IMPORT_REQUEST);
        assert!(payload.contains("TESTKEY"));

        let responded: bool = tx_proxy
            .call(
                "RespondPrompt",
                &(prompt_id.as_str(), r#"{"approved":true}"#),
            )
            .await
            .unwrap();
        assert!(responded);

        // Drain StateChanged signals until Committed arrives over D-Bus!
        let saw_committed = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(msg) = state_sig.next().await {
                let (tid, st, _phase, pct, _done, _tot, _detail): (
                    String,
                    String,
                    String,
                    f64,
                    i64,
                    i64,
                    String,
                ) = msg.body().deserialize().unwrap();
                if tid == live_tx_id && st == "committed" && (pct - 100.0).abs() < f64::EPSILON {
                    return true;
                }
            }
            false
        })
        .await
        .expect("timed out waiting for StateChanged(committed) D-Bus signal");
        assert!(saw_committed);

        forward_cancel.cancel();
        let _ = forward_handle.await;
    }
}
