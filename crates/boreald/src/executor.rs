// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent Multi-Domain Priority Transaction Queue & Executor (`TxExecutor`).
//!
//! Backed by `StateDb` (`tx_journal`, `tx_steps`, `boot_coordination`, `auto_masks`):
//! - Per-domain serialization via `tokio::sync::Semaphore(1)` across 7 distinct lock domains
//!   (`dnf5`, `flatpak-system`, `flatpak-user`, `fwupd`, `atomic`, `homebrew`, `appimage`),
//!   allowing distinct domains to execute concurrently while serializing same-domain jobs.
//! - Strict `(priority ASC, created_at ASC, tx_id ASC)` ordering inside each domain, plus
//!   atomic queue reordering (`reorder_queue`).
//! - Phase-aware cancellation (`CancellationToken`, strictly refuses cancel/pause once
//!   `phase_cancellable == false` / `Committing` with clear human reason).
//! - Interactive prompts (`repo_key_import_request`, `fwupd_device_request`,
//!   `offline_symlink_collision`) via `oneshot::Sender` with fail-closed denial on timeout.
//! - Live `TxBroadcastEvent` (`StateChanged`, `PromptRequired`) over `tokio::sync::broadcast`
//!   for D-Bus signal forwarding.
//! - Tight `IdleTracker::start_job()` (`ActiveJobGuard`) integration so `boreald` never
//!   exits idle while a transaction is active or waiting on a user prompt.

use crate::helper_client::HelperClient;
use crate::service::IdleTracker;
use anyhow::{Context, Result, anyhow, bail};
use boreal_backends::appimage::LocalAppImageBackend;
use boreal_backends::atomic::{AtomicBackend, validate_oci_registry_ref};
use boreal_backends::devtools::DevToolsBackend;
use boreal_backends::dnf5::Dnf5Backend;
use boreal_backends::flatpak::{FlatpakBackend, FlatpakPaths, MigrationExecOptions};
use boreal_backends::fwupd::FwupdBackend;
use boreal_backends::traits::{
    AppImageBackend, AppImageIntegrateOptions, DevToolBackend, FirmwareBackend, MigrationPlan,
    OsDeploymentBackend, PlanFailure, ResolvedPlan, TransactionBackend, TxOperation, TxProgress,
    TxPrompt, TxRequest, UndoPlan,
};
use boreal_core::db::{AutoMaskRecord, BootCoordinationRecord, TxStepRecord};
use boreal_core::{InstallScope, StateDb, TxRecord, TxState, UpdateLane};
use futures_util::future::BoxFuture;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Standard transaction priority tiers (lower numeric value = higher priority).
pub mod priority {
    pub const INTERACTIVE: i32 = 0;
    pub const USER_UPDATE: i32 = 10;
    pub const NORMAL: i32 = 20;
    pub const BACKGROUND: i32 = 30;
}

/// Default timeout for interactive prompts before fail-closed denial.
pub const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

/// Default timeout for awaiting an async `dev.boreal.Helper1.Job`.
pub const DEFAULT_HELPER_JOB_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Well-known interactive prompt kinds forwarded over `PromptRequired`.
pub mod prompt_kind {
    pub const REPO_KEY_IMPORT_REQUEST: &str = "repo_key_import_request";
    pub const FWUPD_DEVICE_REQUEST: &str = "fwupd_device_request";
    pub const OFFLINE_SYMLINK_COLLISION: &str = "offline_symlink_collision";
}

/// Distinct concurrency lock domains (`Semaphore(1)` per domain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LockDomain {
    Dnf5,
    FlatpakSystem,
    FlatpakUser,
    Fwupd,
    Atomic,
    Homebrew,
    AppImage,
}

impl LockDomain {
    pub const ALL: [Self; 7] = [
        Self::Dnf5,
        Self::FlatpakSystem,
        Self::FlatpakUser,
        Self::Fwupd,
        Self::Atomic,
        Self::Homebrew,
        Self::AppImage,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dnf5 => "dnf5",
            Self::FlatpakSystem => "flatpak-system",
            Self::FlatpakUser => "flatpak-user",
            Self::Fwupd => "fwupd",
            Self::Atomic => "atomic",
            Self::Homebrew => "homebrew",
            Self::AppImage => "appimage",
        }
    }

    pub fn for_backend_and_scope(backend: &str, scope: InstallScope) -> Self {
        match backend.trim().to_ascii_lowercase().as_str() {
            "dnf5" | "rpm" | "dnf" | "copr" => Self::Dnf5,
            "flatpak-user" => Self::FlatpakUser,
            "flatpak-system" => Self::FlatpakSystem,
            "flatpak" => match scope {
                InstallScope::User => Self::FlatpakUser,
                InstallScope::System => Self::FlatpakSystem,
            },
            "fwupd" | "firmware" => Self::Fwupd,
            "atomic" | "bootc" | "rpm-ostree" | "rpm_ostree" | "sysext" => Self::Atomic,
            "homebrew" | "brew" | "mise" | "distrobox" | "devtools" => Self::Homebrew,
            "appimage" => Self::AppImage,
            _ => Self::Dnf5,
        }
    }

    pub fn for_tx(tx: &TxRecord) -> Self {
        Self::for_backend_and_scope(&tx.backend, tx.scope)
    }
}

/// Input parameters to enqueue a persistent transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueRequest {
    pub backend: String,
    pub operation: String,
    #[serde(default = "default_scope")]
    pub scope: InstallScope,
    #[serde(default = "default_priority")]
    pub priority: i32,
    pub targets_json: String,
    #[serde(default)]
    pub lane: Option<UpdateLane>,
    #[serde(default)]
    pub resolved_plan_json: Option<String>,
    #[serde(default)]
    pub pre_snapshot_ref: Option<String>,
}

fn default_scope() -> InstallScope {
    InstallScope::System
}

fn default_priority() -> i32 {
    priority::NORMAL
}

impl EnqueueRequest {
    pub fn simple(
        backend: impl Into<String>,
        operation: impl Into<String>,
        targets_json: impl Into<String>,
    ) -> Self {
        Self {
            backend: backend.into(),
            operation: operation.into(),
            scope: InstallScope::System,
            priority: priority::NORMAL,
            targets_json: targets_json.into(),
            lane: None,
            resolved_plan_json: None,
            pre_snapshot_ref: None,
        }
    }
}

/// Structured dry-run specification accepted by `TxExecutor::plan(op_kind, spec_json)`
/// and optionally embedded in `targets_json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanSpec {
    pub backend: Option<String>,
    pub targets: Vec<String>,
    pub scope: Option<String>,
    pub remote: Option<String>,
    pub from_remote: Option<String>,
    pub to_remote: Option<String>,
    pub to_app_id: Option<String>,
    pub canonical_id: Option<String>,
    pub installed_version: Option<String>,
    pub target_version: Option<String>,
    pub offline: bool,
    pub download_only: bool,
    pub allow_erasing: bool,
    pub skip_broken: bool,
    pub skip_unavailable: bool,
    pub ignore_extras: bool,
    pub delete_data: bool,
    pub dry_run: bool,
    pub acknowledge_downgrade_risk: bool,
    pub allow_while_running: bool,
    pub history_id: Option<u64>,
    pub commit: Option<String>,
    pub blocked_version: Option<String>,
    pub image_ref: Option<String>,
    pub owner_project: Option<String>,
    pub enabled: Option<bool>,
    pub action: Option<String>,
    pub device_id: Option<String>,
    pub cab_path: Option<String>,
    pub appimage_path: Option<String>,
    pub expected_sha256: Option<String>,
    pub display_name: Option<String>,
    pub provider: Option<String>,
}

/// Structured preview JSON returned by `Plan(op_kind, spec_json)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanPreview {
    pub backend: String,
    pub op_kind: String,
    pub domain: LockDomain,
    pub lane: UpdateLane,
    pub feasible: bool,
    pub requires_reboot: bool,
    pub helper_required: bool,
    pub helper_available: bool,
    pub summary: String,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_plan: Option<ResolvedPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_failure: Option<PlanFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub migration_plan: Option<MigrationPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_plan: Option<UndoPlan>,
    #[serde(default)]
    pub details: serde_json::Value,
}

/// Live events emitted over `tokio::sync::broadcast` and forwarded as D-Bus signals.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TxBroadcastEvent {
    StateChanged {
        tx_id: String,
        state: String,
        phase: String,
        progress_pct: f64,
        bytes_done: i64,
        bytes_total: i64,
        detail: String,
    },
    PromptRequired {
        tx_id: String,
        prompt_id: String,
        kind: String,
        payload_json: String,
    },
}

/// Decoded user response to a pending interactive prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptResponse {
    pub approved: bool,
    pub reason: Option<String>,
    pub raw_json: String,
}

impl PromptResponse {
    /// Fail-closed parser: strictly requires an explicit boolean approval (`true`).
    pub fn parse_fail_closed(response_json: &str) -> Self {
        let trimmed = response_json.trim();
        let parsed = serde_json::from_str::<serde_json::Value>(trimmed).ok();
        let (approved, reason) = match parsed {
            Some(serde_json::Value::Bool(b)) => (b, None),
            Some(serde_json::Value::Object(map)) => {
                let ok = map
                    .get("approved")
                    .or_else(|| map.get("confirmed"))
                    .or_else(|| map.get("accept"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let reason = map
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                (ok, reason)
            }
            _ => (false, Some("invalid or empty prompt response".to_string())),
        };
        Self {
            approved,
            reason,
            raw_json: response_json.to_string(),
        }
    }
}

/// Final outcome of awaiting an interactive prompt (fail-closed on timeout/cancellation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptDecision {
    Responded(PromptResponse),
    TimedOutDenied,
    CanceledDenied,
}

impl PromptDecision {
    pub fn approved(&self) -> bool {
        match self {
            Self::Responded(r) => r.approved,
            Self::TimedOutDenied | Self::CanceledDenied => false,
        }
    }
}

/// Terminal outcome returned by a `TxRunner::execute` implementation.
#[derive(Debug, Clone)]
pub enum TxExecOutcome {
    Committed { detail: String, bytes_total: i64 },
    StagedReboot { detail: String, bytes_total: i64 },
    Paused { detail: String },
    Canceled { detail: String },
    Failed { code: String, detail: String },
}

/// Sentinel error returned by `TxExecutionContext::update_phase` when a pause or cancel
/// was already requested prior to entering a non-cancellable phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseInterrupted {
    Paused,
    Canceled,
}

/// Pluggable execution trait allowing real backend dispatch in production and deterministic
/// mock runners in unit tests.
pub trait TxRunner: Send + Sync {
    fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>>;
}

struct ActiveTxControl {
    cancel: CancellationToken,
    phase_cancellable: AtomicBool,
    pause_requested: AtomicBool,
    cancel_requested: AtomicBool,
    step_seq: AtomicI64,
}

impl ActiveTxControl {
    fn new(cancellable: bool, initial_step_seq: i64) -> Self {
        Self {
            cancel: CancellationToken::new(),
            phase_cancellable: AtomicBool::new(cancellable),
            pause_requested: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            step_seq: AtomicI64::new(initial_step_seq),
        }
    }

    fn next_seq(&self) -> i64 {
        self.step_seq.fetch_add(1, Ordering::SeqCst) + 1
    }
}

struct PendingPromptEntry {
    tx_id: String,
    #[allow(dead_code)]
    kind: String,
    responder: oneshot::Sender<PromptResponse>,
}

struct DomainSlot {
    semaphore: Arc<Semaphore>,
    dirty: AtomicBool,
}

struct TxExecutorInner {
    state_db: Arc<Mutex<StateDb>>,
    idle: Arc<IdleTracker>,
    helper: HelperClient,
    flatpak_paths: Option<FlatpakPaths>,
    boot_id: String,
    prompt_timeout: Duration,
    domains: HashMap<LockDomain, DomainSlot>,
    controls: Mutex<HashMap<String, Arc<ActiveTxControl>>>,
    prompts: Mutex<HashMap<String, PendingPromptEntry>>,
    events_tx: broadcast::Sender<TxBroadcastEvent>,
    runner: Arc<dyn TxRunner>,
    auto_dispatch: AtomicBool,
}

/// Execution context passed into [`TxRunner::execute`] for phase updates, checkpoints,
/// interactive prompts, and cancellation observation.
#[derive(Clone)]
pub struct TxExecutionContext {
    pub tx: TxRecord,
    pub cancel: CancellationToken,
    executor: TxExecutor,
    control: Arc<ActiveTxControl>,
}

impl TxExecutionContext {
    /// Returns true if `pause(tx_id)` was requested for this transaction.
    pub fn is_pause_requested(&self) -> bool {
        self.control.pause_requested.load(Ordering::SeqCst)
    }

    /// Returns true if `cancel(tx_id)` was requested for this transaction.
    pub fn is_cancel_requested(&self) -> bool {
        self.control.cancel_requested.load(Ordering::SeqCst)
    }

    /// Access the executor's `HelperClient`.
    pub fn helper(&self) -> &HelperClient {
        &self.executor.inner.helper
    }

    /// Construct a `FlatpakBackend` honoring isolated test paths if configured.
    pub fn flatpak_backend(&self) -> FlatpakBackend {
        match &self.executor.inner.flatpak_paths {
            Some(p) => FlatpakBackend::with_paths(p.clone()),
            None => FlatpakBackend::new(),
        }
    }

    /// Default prompt timeout configured on the executor.
    pub fn prompt_timeout(&self) -> Duration {
        self.executor.inner.prompt_timeout
    }

    /// Transition the transaction to a new execution phase, persisting to `StateDb`,
    /// updating `phase_cancellable`, recording a `tx_steps` checkpoint, and broadcasting
    /// `StateChanged`.
    ///
    /// If transitioning into a non-cancellable phase (`cancellable == false` or `Committing`),
    /// checks whether a pause or cancel was already requested and returns `Err(PhaseInterrupted)`
    /// so we never enter `Committing` after an earlier cancel/pause was accepted!
    #[allow(clippy::too_many_arguments)]
    pub fn update_phase(
        &self,
        state: TxState,
        phase: &str,
        cancellable: bool,
        progress_pct: f64,
        bytes_done: i64,
        bytes_total: i64,
        detail: &str,
    ) -> std::result::Result<(), PhaseInterrupted> {
        let effective_cancellable = if matches!(
            state,
            TxState::Committing
                | TxState::PostVerify
                | TxState::StagedReboot
                | TxState::Committed
                | TxState::Canceled
                | TxState::Failed
        ) {
            false
        } else {
            cancellable
        };

        if self.control.cancel_requested.load(Ordering::SeqCst) {
            return Err(PhaseInterrupted::Canceled);
        }
        if self.control.pause_requested.load(Ordering::SeqCst) {
            return Err(PhaseInterrupted::Paused);
        }

        // Flip in-memory phase_cancellable FIRST so any concurrent cancel() observes it atomically.
        self.control
            .phase_cancellable
            .store(effective_cancellable, Ordering::SeqCst);

        // Re-check after store to close any race window with concurrent cancel/pause.
        if !effective_cancellable {
            if self.control.cancel_requested.load(Ordering::SeqCst) {
                return Err(PhaseInterrupted::Canceled);
            }
            if self.control.pause_requested.load(Ordering::SeqCst) {
                return Err(PhaseInterrupted::Paused);
            }
        }

        let now = jiff::Timestamp::now().as_second();
        let seq = self.control.next_seq();
        {
            let db = self
                .executor
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let _ = db.update_tx_state(
                &self.tx.tx_id,
                state,
                effective_cancellable,
                progress_pct,
                bytes_done,
                bytes_total,
                None,
                if detail.is_empty() {
                    None
                } else {
                    Some(detail)
                },
                now,
            );
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: self.tx.tx_id.clone(),
                seq,
                step_kind: phase.to_string(),
                state: state.as_str().to_string(),
                checkpoint_json: if detail.is_empty() {
                    None
                } else {
                    Some(serde_json::json!({ "detail": detail }).to_string())
                },
                updated_at: now,
            });
        }

        self.executor.emit_state_changed(
            &self.tx.tx_id,
            state,
            phase,
            progress_pct,
            bytes_done,
            bytes_total,
            detail,
        );
        Ok(())
    }

    /// Persist a fine-grained step checkpoint into `state.db::tx_steps`.
    pub fn record_step(&self, step_kind: &str, state: &str, checkpoint_json: Option<&str>) {
        let now = jiff::Timestamp::now().as_second();
        let seq = self.control.next_seq();
        let db = self
            .executor
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _ = db.record_tx_step(&TxStepRecord {
            step_id: 0,
            tx_id: self.tx.tx_id.clone(),
            seq,
            step_kind: step_kind.to_string(),
            state: state.to_string(),
            checkpoint_json: checkpoint_json.map(str::to_string),
            updated_at: now,
        });
    }

    /// Record a two-step boot coordination entry in `state.db::boot_coordination`.
    pub fn record_boot_coordination(
        &self,
        backend_id: &str,
        expected_state: &str,
        step_order: i64,
    ) {
        let now = jiff::Timestamp::now().as_second();
        let db = self
            .executor
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _ = db.upsert_boot_coordination(&BootCoordinationRecord {
            coord_id: format!("coord-{}", self.tx.tx_id),
            step_order,
            backend_id: backend_id.to_string(),
            expected_state: expected_state.to_string(),
            boot_id: self.executor.inner.boot_id.clone(),
            status: "pending".to_string(),
            created_at: now,
        });
    }

    /// Persist an auto-mask entry in `state.db::auto_masks` (e.g. after Flatpak rollback).
    pub fn record_auto_mask(
        &self,
        backend_id: &str,
        app_id: &str,
        pinned_commit: &str,
        blocked_version: &str,
    ) {
        let now = jiff::Timestamp::now().as_second();
        let db = self
            .executor
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _ = db.upsert_auto_mask(&AutoMaskRecord {
            id: 0,
            backend_id: backend_id.to_string(),
            app_id: app_id.to_string(),
            pinned_commit: pinned_commit.to_string(),
            blocked_version: blocked_version.to_string(),
            created_at: now,
        });
    }

    /// Emit a `PromptRequired` broadcast event and wait for `respond_prompt` up to `timeout`.
    /// Holds an `ActiveJobGuard` while awaiting response and strictly denies on timeout/cancel!
    pub async fn request_prompt(
        &self,
        kind: &str,
        payload_json: &str,
        timeout: Duration,
    ) -> PromptDecision {
        self.executor
            .request_prompt_for_tx(
                &self.tx.tx_id,
                kind,
                payload_json,
                timeout,
                Some(&self.cancel),
            )
            .await
    }
}

/// Persistent multi-domain priority transaction executor.
#[derive(Clone)]
pub struct TxExecutor {
    inner: Arc<TxExecutorInner>,
}

impl TxExecutor {
    /// Construct a production `TxExecutor` backed by real Boreal backends & `HelperClient`.
    pub fn new(
        state_db: Arc<Mutex<StateDb>>,
        idle: Arc<IdleTracker>,
        helper: HelperClient,
        flatpak_paths: Option<FlatpakPaths>,
        boot_id: String,
    ) -> Self {
        Self::with_runner(
            state_db,
            idle,
            helper,
            flatpak_paths,
            boot_id,
            DEFAULT_PROMPT_TIMEOUT,
            Arc::new(RealBackendRunner),
        )
    }

    /// Construct a `TxExecutor` with a custom pluggable [`TxRunner`] and prompt timeout.
    pub fn with_runner(
        state_db: Arc<Mutex<StateDb>>,
        idle: Arc<IdleTracker>,
        helper: HelperClient,
        flatpak_paths: Option<FlatpakPaths>,
        boot_id: String,
        prompt_timeout: Duration,
        runner: Arc<dyn TxRunner>,
    ) -> Self {
        let mut domains = HashMap::with_capacity(LockDomain::ALL.len());
        for domain in LockDomain::ALL {
            domains.insert(
                domain,
                DomainSlot {
                    semaphore: Arc::new(Semaphore::new(1)),
                    dirty: AtomicBool::new(false),
                },
            );
        }
        let (events_tx, _) = broadcast::channel(256);

        Self {
            inner: Arc::new(TxExecutorInner {
                state_db,
                idle,
                helper,
                flatpak_paths,
                boot_id,
                prompt_timeout,
                domains,
                controls: Mutex::new(HashMap::new()),
                prompts: Mutex::new(HashMap::new()),
                events_tx,
                runner,
                auto_dispatch: AtomicBool::new(true),
            }),
        }
    }

    /// Enable or disable automatic background dispatch on `enqueue`/`resume`.
    pub fn set_auto_dispatch(&self, enabled: bool) {
        self.inner.auto_dispatch.store(enabled, Ordering::SeqCst);
        if enabled {
            self.wake_all_pending();
        }
    }

    /// Subscribe to live `StateChanged` & `PromptRequired` broadcast events.
    pub fn subscribe(&self) -> broadcast::Receiver<TxBroadcastEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Acquire the `Semaphore(1)` permit for a specific domain (useful for direct operations
    /// such as `MigrateFlatpakSource` that must serialize with queued domain work).
    pub async fn acquire_domain_permit(
        &self,
        domain: LockDomain,
    ) -> Result<tokio::sync::OwnedSemaphorePermit> {
        self.domain_semaphore(domain)
            .acquire_owned()
            .await
            .map_err(|_| anyhow!("domain semaphore closed"))
    }

    /// List recent transactions from `StateDb` (default limit 100).
    pub fn list_queue(&self, limit: usize) -> Result<Vec<TxRecord>> {
        let db = self
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(db.list_transactions(limit)?)
    }

    /// List active (non-terminal) transactions ordered by `(priority ASC, created_at ASC)`.
    pub fn list_active(&self) -> Result<Vec<TxRecord>> {
        let db = self
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(db.list_active_transactions()?)
    }

    /// Read a single transaction record from `StateDb`.
    pub fn get_tx(&self, tx_id: &str) -> Result<Option<TxRecord>> {
        let db = self
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(db.get_tx(tx_id)?)
    }

    /// Read recorded step checkpoints for a transaction.
    pub fn list_tx_steps(&self, tx_id: &str) -> Result<Vec<TxStepRecord>> {
        let db = self
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(db.list_tx_steps(tx_id)?)
    }

    /// Persist a new transaction to `StateDb`, emit `StateChanged`, and wake its lock domain.
    pub fn enqueue(&self, req: EnqueueRequest) -> Result<TxRecord> {
        let backend_clean = req.backend.trim();
        let op_clean = req.operation.trim();
        if backend_clean.is_empty() || op_clean.is_empty() {
            bail!("backend and operation must be non-empty");
        }
        let _: serde_json::Value =
            serde_json::from_str(&req.targets_json).context("targets_json must be valid JSON")?;

        let now = jiff::Timestamp::now().as_second();
        let tx_id = Uuid::now_v7().to_string();
        let lane = req
            .lane
            .unwrap_or_else(|| infer_lane(backend_clean, op_clean, &req.targets_json));

        let tx = TxRecord {
            tx_id: tx_id.clone(),
            created_at: now,
            updated_at: now,
            priority: req.priority,
            state: TxState::Queued,
            phase_cancellable: true,
            backend: backend_clean.to_string(),
            operation: op_clean.to_string(),
            scope: req.scope,
            lane,
            targets_json: req.targets_json,
            resolved_plan_json: req.resolved_plan_json,
            pre_snapshot_ref: req.pre_snapshot_ref,
            progress_pct: 0.0,
            bytes_done: 0,
            bytes_total: 0,
            retry_count: 0,
            error_code: None,
            error_detail: None,
            boot_id: self.inner.boot_id.clone(),
        };

        {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            db.enqueue_tx(&tx)?;
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.clone(),
                seq: 0,
                step_kind: "enqueued".to_string(),
                state: TxState::Queued.as_str().to_string(),
                checkpoint_json: None,
                updated_at: now,
            });
        }

        {
            let mut controls = self
                .inner
                .controls
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            controls.insert(tx_id.clone(), Arc::new(ActiveTxControl::new(true, 0)));
        }

        self.emit_state_changed(
            &tx.tx_id,
            TxState::Queued,
            "queued",
            0.0,
            0,
            0,
            &format!(
                "enqueued {} {} (priority {})",
                tx.backend, tx.operation, tx.priority
            ),
        );

        let domain = LockDomain::for_tx(&tx);
        info!(%tx_id, backend = backend_clean, op = op_clean, priority = tx.priority, domain = domain.as_str(), "enqueued transaction");
        self.wake_domain(domain);
        Ok(tx)
    }

    /// Pause a queued or cancellable in-flight transaction and persist `TxState::Paused` in `StateDb`.
    pub fn pause(&self, tx_id: &str) -> Result<(bool, String)> {
        let now = jiff::Timestamp::now().as_second();
        let control = self.get_control(tx_id);

        let tx = {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Some(tx) = db.get_tx(tx_id)? else {
                return Ok((false, format!("transaction '{tx_id}' not found")));
            };

            if tx.state == TxState::Paused {
                return Ok((true, format!("transaction '{tx_id}' is already paused")));
            }

            if matches!(
                tx.state,
                TxState::Committed | TxState::Canceled | TxState::Failed | TxState::StagedReboot
            ) {
                return Ok((
                    false,
                    format!(
                        "cannot pause transaction '{tx_id}' in state '{}'",
                        tx.state.as_str()
                    ),
                ));
            }

            let mem_cancellable = control
                .as_ref()
                .map(|c| c.phase_cancellable.load(Ordering::SeqCst))
                .unwrap_or(tx.phase_cancellable);

            if !tx.phase_cancellable
                || !mem_cancellable
                || matches!(tx.state, TxState::Committing | TxState::PostVerify)
            {
                return Ok((
                    false,
                    format!(
                        "cannot pause transaction '{tx_id}' during non-cancellable phase '{}'",
                        tx.state.as_str()
                    ),
                ));
            }

            if let Some(ctrl) = &control {
                ctrl.pause_requested.store(true, Ordering::SeqCst);
                ctrl.cancel.cancel();
            }

            db.update_tx_state(
                tx_id,
                TxState::Paused,
                true,
                tx.progress_pct,
                tx.bytes_done,
                tx.bytes_total,
                None,
                Some("paused by client"),
                now,
            )?;
            let seq = control.as_ref().map(|c| c.next_seq()).unwrap_or(1);
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.to_string(),
                seq,
                step_kind: "paused".to_string(),
                state: TxState::Paused.as_str().to_string(),
                checkpoint_json: None,
                updated_at: now,
            });
            tx
        };

        self.emit_state_changed(
            tx_id,
            TxState::Paused,
            "paused",
            tx.progress_pct,
            tx.bytes_done,
            tx.bytes_total,
            "paused by client",
        );

        Ok((true, format!("paused transaction '{tx_id}'")))
    }

    /// Resume a `Paused` or `InterruptedRecoverable` transaction back to `Queued` and wake its domain.
    pub fn resume(&self, tx_id: &str) -> Result<(bool, String)> {
        let now = jiff::Timestamp::now().as_second();
        let tx = {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Some(tx) = db.get_tx(tx_id)? else {
                return Ok((false, format!("transaction '{tx_id}' not found")));
            };

            if tx.state == TxState::Queued {
                return Ok((true, format!("transaction '{tx_id}' is already queued")));
            }

            if !matches!(tx.state, TxState::Paused | TxState::InterruptedRecoverable) {
                return Ok((
                    false,
                    format!(
                        "cannot resume transaction '{tx_id}' from state '{}'",
                        tx.state.as_str()
                    ),
                ));
            }

            db.update_tx_state(
                tx_id,
                TxState::Queued,
                true,
                tx.progress_pct,
                tx.bytes_done,
                tx.bytes_total,
                None,
                Some("resumed by client"),
                now,
            )?;
            let steps_count = db.list_tx_steps(tx_id).map(|v| v.len() as i64).unwrap_or(0);
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.to_string(),
                seq: steps_count + 1,
                step_kind: "resumed".to_string(),
                state: TxState::Queued.as_str().to_string(),
                checkpoint_json: None,
                updated_at: now,
            });
            tx
        };

        {
            let mut controls = self
                .inner
                .controls
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let seq = controls
                .get(tx_id)
                .map(|c| c.step_seq.load(Ordering::SeqCst))
                .unwrap_or(1);
            controls.insert(tx_id.to_string(), Arc::new(ActiveTxControl::new(true, seq)));
        }

        self.emit_state_changed(
            tx_id,
            TxState::Queued,
            "resumed",
            tx.progress_pct,
            tx.bytes_done,
            tx.bytes_total,
            "resumed by client",
        );

        self.wake_domain(LockDomain::for_tx(&tx));
        Ok((true, format!("resumed transaction '{tx_id}'")))
    }

    /// Phase-aware cancellation: cancels cleanly in `Queued`/`Downloading`/etc., and strictly
    /// refuses once `phase_cancellable == false` (e.g. `Committing`, `PostVerify`, `StagedReboot`).
    pub fn cancel(&self, tx_id: &str) -> Result<(bool, String)> {
        let now = jiff::Timestamp::now().as_second();
        let control = self.get_control(tx_id);

        let tx = {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Some(tx) = db.get_tx(tx_id)? else {
                return Ok((false, format!("transaction '{tx_id}' not found")));
            };

            if matches!(
                tx.state,
                TxState::Committed | TxState::Canceled | TxState::Failed
            ) {
                return Ok((
                    false,
                    format!(
                        "transaction '{tx_id}' is already in terminal state '{}'",
                        tx.state.as_str()
                    ),
                ));
            }

            let mem_cancellable = control
                .as_ref()
                .map(|c| c.phase_cancellable.load(Ordering::SeqCst))
                .unwrap_or(tx.phase_cancellable);

            if !tx.phase_cancellable
                || !mem_cancellable
                || matches!(
                    tx.state,
                    TxState::Committing | TxState::PostVerify | TxState::StagedReboot
                )
            {
                return Ok((
                    false,
                    format!(
                        "cannot cancel transaction '{tx_id}': currently in non-cancellable phase '{}' (cannot safely abort atomic commit)",
                        tx.state.as_str()
                    ),
                ));
            }

            if let Some(ctrl) = &control {
                ctrl.cancel_requested.store(true, Ordering::SeqCst);
                ctrl.phase_cancellable.store(false, Ordering::SeqCst);
                ctrl.cancel.cancel();
            }

            db.update_tx_state(
                tx_id,
                TxState::Canceled,
                false,
                tx.progress_pct,
                tx.bytes_done,
                tx.bytes_total,
                Some("CANCELED"),
                Some("canceled by client"),
                now,
            )?;
            let seq = control.as_ref().map(|c| c.next_seq()).unwrap_or(1);
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.to_string(),
                seq,
                step_kind: "canceled".to_string(),
                state: TxState::Canceled.as_str().to_string(),
                checkpoint_json: None,
                updated_at: now,
            });
            tx
        };

        // Fail-closed deny any pending interactive prompt associated with this tx.
        self.deny_prompts_for_tx(tx_id, "transaction canceled by client");

        self.emit_state_changed(
            tx_id,
            TxState::Canceled,
            "canceled",
            tx.progress_pct,
            tx.bytes_done,
            tx.bytes_total,
            "canceled by client",
        );

        Ok((true, format!("canceled transaction '{tx_id}'")))
    }

    /// Atomically update priorities of pending transactions in `StateDb` according to the
    /// caller-supplied `ordered_tx_ids` order (`ordered_tx_ids[0]` receives priority `0`,
    /// `ordered_tx_ids[1]` receives `1`, etc.).
    pub fn reorder_queue(&self, ordered_tx_ids: &[String]) -> Result<bool> {
        if ordered_tx_ids.is_empty() {
            return Ok(false);
        }

        let now = jiff::Timestamp::now().as_second();
        let mut updated_any = false;
        let mut domains_to_wake = Vec::new();

        {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let conn = db.connection();
            conn.execute_batch("SAVEPOINT boreal_reorder_queue;")?;

            let res: Result<()> = (|| {
                for (idx, tx_id) in ordered_tx_ids.iter().enumerate() {
                    let prio = idx as i32;
                    let changed = conn.execute(
                        "UPDATE tx_journal
                         SET priority = ?2, updated_at = ?3
                         WHERE tx_id = ?1
                           AND state IN ('queued', 'paused', 'interrupted_recoverable')",
                        params![tx_id, prio, now],
                    )?;
                    if changed > 0 {
                        updated_any = true;
                        if let Some(tx) = db.get_tx(tx_id)?
                            && tx.state == TxState::Queued
                        {
                            let domain = LockDomain::for_tx(&tx);
                            if !domains_to_wake.contains(&domain) {
                                domains_to_wake.push(domain);
                            }
                        }
                    }
                }
                Ok(())
            })();

            match res {
                Ok(()) => {
                    conn.execute_batch("RELEASE SAVEPOINT boreal_reorder_queue;")?;
                }
                Err(err) => {
                    let _ = conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT boreal_reorder_queue; RELEASE SAVEPOINT boreal_reorder_queue;",
                    );
                    return Err(err);
                }
            }
        }

        for domain in domains_to_wake {
            self.wake_domain(domain);
        }
        Ok(updated_any)
    }

    /// Resolve a pending interactive prompt (`PromptRequired`) via its `oneshot::Sender`.
    /// Returns `true` if the prompt existed and received the response; `false` otherwise.
    pub fn respond_prompt(&self, prompt_id: &str, response_json: &str) -> bool {
        self.inner.idle.touch();
        let entry = {
            let mut prompts = self.inner.prompts.lock().unwrap_or_else(|p| p.into_inner());
            prompts.remove(prompt_id)
        };
        let Some(entry) = entry else {
            return false;
        };
        let resp = PromptResponse::parse_fail_closed(response_json);
        debug!(prompt_id, tx_id = %entry.tx_id, approved = resp.approved, "resolved interactive prompt");
        entry.responder.send(resp).is_ok()
    }

    /// Emit `PromptRequired` for `tx_id` and await user response up to `timeout`.
    /// Strictly fails closed (`PromptDecision::TimedOutDenied` / `approved() == false`) on timeout!
    pub async fn request_prompt_for_tx(
        &self,
        tx_id: &str,
        kind: &str,
        payload_json: &str,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> PromptDecision {
        // Hold ActiveJobGuard for the entire prompt wait so boreald NEVER exits idle!
        let _prompt_guard = self.inner.idle.start_job();

        let prompt_id = Uuid::now_v7().to_string();
        let (tx_oneshot, rx_oneshot) = oneshot::channel::<PromptResponse>();

        {
            let mut prompts = self.inner.prompts.lock().unwrap_or_else(|p| p.into_inner());
            prompts.insert(
                prompt_id.clone(),
                PendingPromptEntry {
                    tx_id: tx_id.to_string(),
                    kind: kind.to_string(),
                    responder: tx_oneshot,
                },
            );
        }

        self.record_prompt_step(tx_id, kind, "awaiting_response", Some(payload_json));

        let _ = self.inner.events_tx.send(TxBroadcastEvent::PromptRequired {
            tx_id: tx_id.to_string(),
            prompt_id: prompt_id.clone(),
            kind: kind.to_string(),
            payload_json: payload_json.to_string(),
        });

        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);

        let decision = if let Some(tok) = cancel {
            tokio::select! {
                res = rx_oneshot => match res {
                    Ok(resp) => PromptDecision::Responded(resp),
                    Err(_) => PromptDecision::CanceledDenied,
                },
                _ = &mut sleep => PromptDecision::TimedOutDenied,
                _ = tok.cancelled() => PromptDecision::CanceledDenied,
            }
        } else {
            tokio::select! {
                res = rx_oneshot => match res {
                    Ok(resp) => PromptDecision::Responded(resp),
                    Err(_) => PromptDecision::CanceledDenied,
                },
                _ = &mut sleep => PromptDecision::TimedOutDenied,
            }
        };

        // Clean up map entry if timed out or canceled before respond_prompt arrived.
        {
            let mut prompts = self.inner.prompts.lock().unwrap_or_else(|p| p.into_inner());
            prompts.remove(&prompt_id);
        }

        let step_state = match &decision {
            PromptDecision::Responded(r) if r.approved => "approved",
            PromptDecision::Responded(_) => "denied",
            PromptDecision::TimedOutDenied => "timed_out_denied",
            PromptDecision::CanceledDenied => "canceled_denied",
        };
        self.record_prompt_step(tx_id, kind, step_state, None);
        decision
    }

    /// Wake workers for all lock domains that currently have `Queued` transactions in `StateDb`.
    pub fn wake_all_pending(&self) {
        let Ok(active) = self.list_active() else {
            return;
        };
        let mut seen = Vec::new();
        for tx in active.into_iter().filter(|t| t.state == TxState::Queued) {
            let domain = LockDomain::for_tx(&tx);
            if !seen.contains(&domain) {
                seen.push(domain);
                self.wake_domain(domain);
            }
        }
    }

    /// Dry-run plan preview (`dev.boreal.Store1.Transactions.Plan(op_kind, spec_json)`).
    pub async fn plan(&self, op_kind: &str, spec_json: &str) -> Result<PlanPreview> {
        let _guard = self.inner.idle.start_job();
        let op_clean = op_kind.trim().to_ascii_lowercase();
        if op_clean.is_empty() {
            bail!("op_kind must be non-empty");
        }
        let spec: PlanSpec = if spec_json.trim().is_empty() {
            PlanSpec::default()
        } else {
            serde_json::from_str(spec_json).context("invalid spec_json for Plan")?
        };

        let backend = spec
            .backend
            .clone()
            .unwrap_or_else(|| infer_backend_for_op(&op_clean))
            .to_ascii_lowercase();
        let scope = spec
            .scope
            .as_deref()
            .map(InstallScope::parse_str)
            .unwrap_or(InstallScope::System);
        let domain = LockDomain::for_backend_and_scope(&backend, scope);
        let helper_available = self.inner.helper.is_available().await;

        match backend.as_str() {
            "dnf5" | "rpm" | "dnf" => {
                self.plan_dnf5(&op_clean, &spec, scope, domain, helper_available)
                    .await
            }
            "copr" => self.plan_copr(&op_clean, &spec, domain, helper_available),
            "flatpak" | "flatpak-system" | "flatpak-user" => {
                self.plan_flatpak(&op_clean, &spec, scope, domain, helper_available)
            }
            "bootc" | "atomic" | "rpm-ostree" | "rpm_ostree" | "sysext" => {
                self.plan_atomic(&backend, &op_clean, &spec, domain, helper_available)
                    .await
            }
            "fwupd" | "firmware" => self.plan_fwupd(&op_clean, domain, helper_available).await,
            "homebrew" | "brew" | "mise" | "distrobox" | "devtools" => Ok(PlanPreview {
                backend: backend.clone(),
                op_kind: op_clean,
                domain,
                lane: UpdateLane::Lane1Live,
                feasible: !spec.targets.is_empty(),
                requires_reboot: false,
                helper_required: false,
                helper_available,
                summary: if spec.targets.is_empty() {
                    "No developer tool targets specified".to_string()
                } else {
                    format!(
                        "Ready to run {backend} action on {} target(s)",
                        spec.targets.len()
                    )
                },
                warnings: Vec::new(),
                resolved_plan: None,
                plan_failure: None,
                migration_plan: None,
                undo_plan: None,
                details: serde_json::json!({ "targets": spec.targets }),
            }),
            "appimage" => {
                self.plan_appimage(&op_clean, &spec, domain, helper_available)
                    .await
            }
            other => bail!("unsupported backend '{other}' in Plan"),
        }
    }

    async fn plan_dnf5(
        &self,
        op_clean: &str,
        spec: &PlanSpec,
        scope: InstallScope,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let dnf5 = Dnf5Backend::new();

        if matches!(op_clean, "undo" | "history_undo" | "dnf_undo") {
            let history_id = spec
                .history_id
                .ok_or_else(|| anyhow!("history_id is required to plan DNF5 undo"))?;
            let undo = if helper_available {
                match self.inner.helper.dnf_history_undo_plan(history_id).await {
                    Ok(hp) => hp.to_undo_plan(),
                    Err(_) => dnf5.plan_undo(history_id).await?,
                }
            } else {
                dnf5.plan_undo(history_id).await?
            };
            let feasible = matches!(
                undo.feasibility,
                boreal_backends::traits::UndoFeasibility::FeasibleClean
                    | boreal_backends::traits::UndoFeasibility::FeasibleWithRemovals
            );
            return Ok(PlanPreview {
                backend: "dnf5".to_string(),
                op_kind: op_clean.to_string(),
                domain,
                lane: UpdateLane::Lane1Live,
                feasible,
                requires_reboot: false,
                helper_required: true,
                helper_available,
                summary: undo.summary.clone(),
                warnings: Vec::new(),
                resolved_plan: None,
                plan_failure: None,
                migration_plan: None,
                undo_plan: Some(undo),
                details: serde_json::json!({ "history_id": history_id }),
            });
        }

        let mut warnings = Vec::new();
        let locks = dnf5.check_locks();
        if !locks.is_empty() {
            warnings.push(format!(
                "DNF5/RPM lock currently held by {} process(es) (first PID {})",
                locks.len(),
                locks[0].pid
            ));
        }

        let offline_pending = dnf5
            .offline_status()
            .await
            .map(|s| s.pending)
            .unwrap_or(false);
        let operation = parse_tx_operation(op_clean, spec.offline);
        let offline = spec.offline || operation == TxOperation::OfflineUpgrade;
        if offline_pending && !offline {
            warnings.push(
                "A dnf5 offline transaction is already staged (`Offline.get_status().pending == true`). Running a live RPM transaction will invalidate the staged offline update (`dnf5#2997`)."
                    .to_string(),
            );
        }

        let tx_req = TxRequest {
            targets: spec.targets.clone(),
            operation,
            scope,
            allow_erasing: spec.allow_erasing,
            install_weak_deps: None,
            clean_requirements_on_remove: None,
            offline,
            download_only: spec.download_only,
            repo_ids: Vec::new(),
            skip_broken: spec.skip_broken,
            skip_unavailable: spec.skip_unavailable,
        };

        match dnf5.plan(&tx_req).await {
            Ok(resolved) => {
                let requires_reboot = resolved.requires_reboot || offline;
                warnings.extend(resolved.warnings.clone());
                Ok(PlanPreview {
                    backend: "dnf5".to_string(),
                    op_kind: op_clean.to_string(),
                    domain,
                    lane: if requires_reboot {
                        UpdateLane::Lane2OfflineReboot
                    } else {
                        UpdateLane::Lane1Live
                    },
                    feasible: true,
                    requires_reboot,
                    helper_required: false,
                    helper_available,
                    summary: format!(
                        "Resolved {} RPM change(s) ({} download bytes)",
                        resolved.deltas.len(),
                        resolved.total_download_bytes
                    ),
                    warnings,
                    resolved_plan: Some(resolved),
                    plan_failure: None,
                    migration_plan: None,
                    undo_plan: None,
                    details: serde_json::json!({
                        "offline_staged_pending": offline_pending,
                        "lock_holders": locks,
                    }),
                })
            }
            Err(failure) => Ok(PlanPreview {
                backend: "dnf5".to_string(),
                op_kind: op_clean.to_string(),
                domain,
                lane: if offline {
                    UpdateLane::Lane2OfflineReboot
                } else {
                    UpdateLane::Lane1Live
                },
                feasible: false,
                requires_reboot: offline,
                helper_required: false,
                helper_available,
                summary: failure.summary.clone(),
                warnings,
                resolved_plan: None,
                plan_failure: Some(failure),
                migration_plan: None,
                undo_plan: None,
                details: serde_json::json!({
                    "offline_staged_pending": offline_pending,
                    "lock_holders": locks,
                }),
            }),
        }
    }

    fn plan_copr(
        &self,
        op_clean: &str,
        spec: &PlanSpec,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let owner_project = spec
            .owner_project
            .as_deref()
            .or_else(|| spec.targets.first().map(String::as_str))
            .unwrap_or_default()
            .trim();
        let valid = !owner_project.is_empty()
            && owner_project.contains('/')
            && !owner_project.starts_with('-')
            && !owner_project.chars().any(char::is_whitespace);
        let enabled = spec.enabled.unwrap_or(op_clean != "copr_disable");
        let mut warnings = Vec::new();
        if !helper_available {
            warnings.push(
                "dev.boreal.Helper1 is not installed/registered on System D-Bus; COPR mutations require boreal-helper."
                    .to_string(),
            );
        }
        Ok(PlanPreview {
            backend: "copr".to_string(),
            op_kind: op_clean.to_string(),
            domain,
            lane: UpdateLane::Lane1Live,
            feasible: valid && helper_available,
            requires_reboot: false,
            helper_required: true,
            helper_available,
            summary: if valid {
                format!(
                    "{} COPR repository '{owner_project}' via boreal-helper",
                    if enabled { "Enable" } else { "Disable" }
                )
            } else {
                format!("Invalid COPR owner/project identifier '{owner_project}'")
            },
            warnings,
            resolved_plan: None,
            plan_failure: None,
            migration_plan: None,
            undo_plan: None,
            details: serde_json::json!({
                "owner_project": owner_project,
                "enabled": enabled,
            }),
        })
    }

    fn plan_flatpak(
        &self,
        op_clean: &str,
        spec: &PlanSpec,
        scope: InstallScope,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let fp = match &self.inner.flatpak_paths {
            Some(p) => FlatpakBackend::with_paths(p.clone()),
            None => FlatpakBackend::new(),
        };

        if matches!(op_clean, "migrate" | "migrate_source") {
            let from_app = spec
                .canonical_id
                .as_deref()
                .or_else(|| spec.targets.first().map(String::as_str))
                .ok_or_else(|| anyhow!("canonical_id or target required for Flatpak migration"))?;
            let to_app = spec.to_app_id.as_deref().unwrap_or(from_app);
            let from_remote = spec.from_remote.as_deref().unwrap_or("fedora");
            let to_remote = spec.to_remote.as_deref().unwrap_or("flathub");
            let mplan = fp.plan_migration(
                from_app,
                from_remote,
                to_app,
                to_remote,
                spec.installed_version.as_deref(),
                spec.target_version.as_deref(),
                scope,
            )?;
            let mut warnings = Vec::new();
            if mplan.app_is_running {
                warnings.push(format!(
                    "{from_app} appears to be running; close it before cutover."
                ));
            }
            if let Some(risk) = &mplan.downgrade_risk {
                warnings.push(risk.warning.clone());
            }
            let feasible =
                mplan.has_sufficient_space && (!mplan.app_is_running || spec.allow_while_running);
            return Ok(PlanPreview {
                backend: "flatpak".to_string(),
                op_kind: op_clean.to_string(),
                domain,
                lane: UpdateLane::Lane1Live,
                feasible,
                requires_reboot: false,
                helper_required: false,
                helper_available,
                summary: format!(
                    "6-phase zero-data-loss migration {} ({}) -> {} ({})",
                    mplan.from_app_id, mplan.from_remote, mplan.to_app_id, mplan.to_remote
                ),
                warnings,
                resolved_plan: None,
                plan_failure: None,
                migration_plan: Some(mplan),
                undo_plan: None,
                details: serde_json::json!({ "scope": scope.as_str() }),
            });
        }

        let remote = spec.remote.as_deref().unwrap_or("flathub");
        let mut warnings = Vec::new();
        if op_clean == "rollback" {
            let remotes = fp.list_remotes_sync().unwrap_or_default();
            if remotes
                .iter()
                .any(|r| r.id == remote && r.scope == scope && r.is_oci)
            {
                warnings.push(format!(
                    "Remote '{remote}' is an OCI remote without OSTree commit history; migrate to Flathub for full rollback."
                ));
            }
        }

        let op = parse_tx_operation(op_clean, false);
        let deltas = spec
            .targets
            .iter()
            .map(|t| boreal_backends::traits::PackageDelta {
                object_type: "flatpak".to_string(),
                action: op.as_str().to_string(),
                name: t.clone(),
                arch: std::env::consts::ARCH.to_string(),
                evr: spec.commit.clone().unwrap_or_default(),
                from_evr: None,
                repo_id: remote.to_string(),
                from_repo_id: None,
                download_bytes: 0,
                install_bytes: 0,
                reason: "user".to_string(),
                replaces: Vec::new(),
            })
            .collect();

        Ok(PlanPreview {
            backend: "flatpak".to_string(),
            op_kind: op_clean.to_string(),
            domain,
            lane: UpdateLane::Lane1Live,
            feasible: !spec.targets.is_empty() || op == TxOperation::Upgrade,
            requires_reboot: false,
            helper_required: false,
            helper_available,
            summary: format!(
                "Flatpak {} ({}) for {} target(s)",
                op.as_str(),
                scope.as_str(),
                spec.targets.len()
            ),
            warnings,
            resolved_plan: Some(ResolvedPlan {
                backend_id: "flatpak".to_string(),
                operation: op,
                scope,
                offline: false,
                download_only: spec.download_only,
                deltas,
                total_download_bytes: 0,
                net_install_bytes: 0,
                warnings: Vec::new(),
                requires_reboot: false,
                raw_result_code: 0,
            }),
            plan_failure: None,
            migration_plan: None,
            undo_plan: None,
            details: serde_json::json!({ "remote": remote, "scope": scope.as_str() }),
        })
    }

    async fn plan_atomic(
        &self,
        backend: &str,
        op_clean: &str,
        spec: &PlanSpec,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let mut warnings = Vec::new();
        let mut feasible = helper_available;
        if !helper_available {
            warnings.push(
                "dev.boreal.Helper1 is not available on System D-Bus; bootc/sysext operations require boreal-helper."
                    .to_string(),
            );
        }

        if op_clean == "switch" || op_clean == "bootc_switch" {
            let image_ref = spec
                .image_ref
                .as_deref()
                .or_else(|| spec.targets.first().map(String::as_str))
                .unwrap_or_default();
            if let Err(err) = validate_oci_registry_ref(image_ref) {
                feasible = false;
                warnings.push(err.to_string());
            }
        }

        let status = AtomicBackend::new(backend != "rpm-ostree" && backend != "rpm_ostree")
            .status()
            .await
            .ok();

        Ok(PlanPreview {
            backend: backend.to_string(),
            op_kind: op_clean.to_string(),
            domain,
            lane: UpdateLane::Lane2OfflineReboot,
            feasible,
            requires_reboot: !spec.download_only && backend != "sysext",
            helper_required: true,
            helper_available,
            summary: format!("Atomic OS action '{op_clean}' via {backend}"),
            warnings,
            resolved_plan: None,
            plan_failure: None,
            migration_plan: None,
            undo_plan: None,
            details: serde_json::json!({
                "download_only": spec.download_only,
                "image_ref": spec.image_ref,
                "deployment_status": status,
            }),
        })
    }

    async fn plan_fwupd(
        &self,
        op_clean: &str,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let fw = FwupdBackend::new();
        let gate = fw.check_battery_gate().await.ok();
        let mut warnings = Vec::new();
        let mut feasible = true;
        if let Some(g) = &gate {
            if !g.allowed {
                feasible = false;
                if let Some(r) = &g.block_reason {
                    warnings.push(r.clone());
                }
            }
            if let Some(adv) = &g.tpm2_luks_advisory {
                warnings.push(adv.clone());
            }
        }
        Ok(PlanPreview {
            backend: "fwupd".to_string(),
            op_kind: op_clean.to_string(),
            domain,
            lane: UpdateLane::Lane2OfflineReboot,
            feasible,
            requires_reboot: true,
            helper_required: false,
            helper_available,
            summary: "Hardware firmware update preflight via fwupd".to_string(),
            warnings,
            resolved_plan: None,
            plan_failure: None,
            migration_plan: None,
            undo_plan: None,
            details: serde_json::json!({ "battery_gate": gate }),
        })
    }

    async fn plan_appimage(
        &self,
        op_clean: &str,
        spec: &PlanSpec,
        domain: LockDomain,
        helper_available: bool,
    ) -> Result<PlanPreview> {
        let path_str = spec
            .appimage_path
            .as_deref()
            .or_else(|| spec.targets.first().map(String::as_str))
            .unwrap_or_default();
        let backend = LocalAppImageBackend::new();
        if !path_str.is_empty() && op_clean == "install" {
            let info = backend
                .inspect_file(PathBuf::from(path_str).as_path())
                .await?;
            return Ok(PlanPreview {
                backend: "appimage".to_string(),
                op_kind: op_clean.to_string(),
                domain,
                lane: UpdateLane::Lane1Live,
                feasible: info.is_elf,
                requires_reboot: false,
                helper_required: false,
                helper_available,
                summary: format!(
                    "AppImage ELF{} type {} ({:?}, {} bytes)",
                    info.elf_bits, info.appimage_type, info.payload_kind, info.file_size
                ),
                warnings: if info.requires_extraction {
                    vec![
                        "Host FUSE runtime unavailable; AppImage will be extracted safely."
                            .to_string(),
                    ]
                } else {
                    Vec::new()
                },
                resolved_plan: None,
                plan_failure: None,
                migration_plan: None,
                undo_plan: None,
                details: serde_json::to_value(info).unwrap_or_default(),
            });
        }
        Ok(PlanPreview {
            backend: "appimage".to_string(),
            op_kind: op_clean.to_string(),
            domain,
            lane: UpdateLane::Lane1Live,
            feasible: !path_str.is_empty(),
            requires_reboot: false,
            helper_required: false,
            helper_available,
            summary: format!("AppImage action '{op_clean}'"),
            warnings: Vec::new(),
            resolved_plan: None,
            plan_failure: None,
            migration_plan: None,
            undo_plan: None,
            details: serde_json::json!({ "target": path_str }),
        })
    }

    // ---- Internal worker scheduling & execution ----

    fn domain_semaphore(&self, domain: LockDomain) -> Arc<Semaphore> {
        Arc::clone(&self.inner.domains[&domain].semaphore)
    }

    fn domain_dirty(&self, domain: LockDomain) -> &AtomicBool {
        &self.inner.domains[&domain].dirty
    }

    fn get_control(&self, tx_id: &str) -> Option<Arc<ActiveTxControl>> {
        self.inner
            .controls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(tx_id)
            .cloned()
    }

    fn wake_domain(&self, domain: LockDomain) {
        self.domain_dirty(domain).store(true, Ordering::SeqCst);
        if !self.inner.auto_dispatch.load(Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let sem = self.domain_semaphore(domain);
        if let Ok(permit) = sem.try_acquire_owned() {
            let exec = self.clone();
            handle.spawn(async move {
                exec.run_domain_loop(domain, permit).await;
            });
        }
    }

    async fn run_domain_loop(
        &self,
        domain: LockDomain,
        mut permit: tokio::sync::OwnedSemaphorePermit,
    ) {
        loop {
            self.domain_dirty(domain).store(false, Ordering::SeqCst);
            match self.claim_next_queued_for_domain(domain) {
                Ok(Some((tx, control))) => {
                    self.execute_claimed_tx(tx, control).await;
                }
                Ok(None) => {
                    drop(permit);
                    if self.domain_dirty(domain).load(Ordering::SeqCst)
                        && self.inner.auto_dispatch.load(Ordering::SeqCst)
                        && let Ok(new_permit) = self.domain_semaphore(domain).try_acquire_owned()
                    {
                        permit = new_permit;
                        continue;
                    }
                    break;
                }
                Err(err) => {
                    warn!(domain = domain.as_str(), error = %err, "failed to claim next queued transaction");
                    break;
                }
            }
        }
    }

    fn claim_next_queued_for_domain(
        &self,
        domain: LockDomain,
    ) -> Result<Option<(TxRecord, Arc<ActiveTxControl>)>> {
        let now = jiff::Timestamp::now().as_second();
        let claimed = {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let mut candidates: Vec<TxRecord> = db
                .list_active_transactions()?
                .into_iter()
                .filter(|tx| tx.state == TxState::Queued && LockDomain::for_tx(tx) == domain)
                .collect();
            candidates.sort_by(|a, b| {
                a.priority
                    .cmp(&b.priority)
                    .then(a.created_at.cmp(&b.created_at))
                    .then(a.tx_id.cmp(&b.tx_id))
            });
            let Some(mut tx) = candidates.into_iter().next() else {
                return Ok(None);
            };
            db.update_tx_state(
                &tx.tx_id,
                TxState::Preflight,
                true,
                tx.progress_pct,
                tx.bytes_done,
                tx.bytes_total,
                None,
                Some("starting transaction"),
                now,
            )?;
            let steps_count = db
                .list_tx_steps(&tx.tx_id)
                .map(|v| v.len() as i64)
                .unwrap_or(0);
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx.tx_id.clone(),
                seq: steps_count + 1,
                step_kind: "preflight".to_string(),
                state: TxState::Preflight.as_str().to_string(),
                checkpoint_json: None,
                updated_at: now,
            });
            tx.state = TxState::Preflight;
            tx.phase_cancellable = true;
            tx.updated_at = now;
            (tx, steps_count + 1)
        };

        let (tx, seq) = claimed;
        let control = {
            let mut controls = self
                .inner
                .controls
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let ctrl = controls
                .entry(tx.tx_id.clone())
                .or_insert_with(|| Arc::new(ActiveTxControl::new(true, seq)));
            ctrl.step_seq.fetch_max(seq, Ordering::SeqCst);
            Arc::clone(ctrl)
        };

        self.emit_state_changed(
            &tx.tx_id,
            TxState::Preflight,
            "preflight",
            tx.progress_pct,
            tx.bytes_done,
            tx.bytes_total,
            "starting transaction",
        );

        Ok(Some((tx, control)))
    }

    async fn execute_claimed_tx(&self, tx: TxRecord, control: Arc<ActiveTxControl>) {
        // Hold ActiveJobGuard for the entire active execution so boreald never exits idle!
        let _active_guard = self.inner.idle.start_job();

        if control.cancel_requested.load(Ordering::SeqCst) {
            return;
        }
        if control.pause_requested.load(Ordering::SeqCst) {
            return;
        }

        let ctx = TxExecutionContext {
            tx: tx.clone(),
            cancel: control.cancel.clone(),
            executor: self.clone(),
            control: Arc::clone(&control),
        };

        let run_result = self.inner.runner.execute(ctx).await;
        let now = jiff::Timestamp::now().as_second();

        // Check if pause or cancel already transitioned StateDb externally.
        if control.pause_requested.load(Ordering::SeqCst) {
            debug!(tx_id = %tx.tx_id, "transaction yielded for pause");
            return;
        }
        if control.cancel_requested.load(Ordering::SeqCst) {
            debug!(tx_id = %tx.tx_id, "transaction yielded for cancel");
            self.cleanup_control(&tx.tx_id);
            return;
        }

        match run_result {
            Ok(TxExecOutcome::Committed {
                detail,
                bytes_total,
            }) => {
                control.phase_cancellable.store(false, Ordering::SeqCst);
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::Committed,
                    false,
                    100.0,
                    bytes_total,
                    bytes_total,
                    None,
                    Some(&detail),
                    now,
                    "committed",
                );
                self.cleanup_control(&tx.tx_id);
            }
            Ok(TxExecOutcome::StagedReboot {
                detail,
                bytes_total,
            }) => {
                control.phase_cancellable.store(false, Ordering::SeqCst);
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::StagedReboot,
                    false,
                    100.0,
                    bytes_total,
                    bytes_total,
                    None,
                    Some(&detail),
                    now,
                    "staged_reboot",
                );
                self.cleanup_control(&tx.tx_id);
            }
            Ok(TxExecOutcome::Paused { detail }) => {
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::Paused,
                    true,
                    tx.progress_pct,
                    tx.bytes_done,
                    tx.bytes_total,
                    None,
                    Some(&detail),
                    now,
                    "paused",
                );
            }
            Ok(TxExecOutcome::Canceled { detail }) => {
                control.phase_cancellable.store(false, Ordering::SeqCst);
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::Canceled,
                    false,
                    tx.progress_pct,
                    tx.bytes_done,
                    tx.bytes_total,
                    Some("CANCELED"),
                    Some(&detail),
                    now,
                    "canceled",
                );
                self.cleanup_control(&tx.tx_id);
            }
            Ok(TxExecOutcome::Failed { code, detail }) => {
                control.phase_cancellable.store(false, Ordering::SeqCst);
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::Failed,
                    false,
                    tx.progress_pct,
                    tx.bytes_done,
                    tx.bytes_total,
                    Some(&code),
                    Some(&detail),
                    now,
                    "failed",
                );
                self.cleanup_control(&tx.tx_id);
            }
            Err(err) => {
                control.phase_cancellable.store(false, Ordering::SeqCst);
                let detail = err.to_string();
                warn!(tx_id = %tx.tx_id, error = %detail, "transaction execution failed");
                self.finalize_tx(
                    &tx.tx_id,
                    &control,
                    TxState::Failed,
                    false,
                    tx.progress_pct,
                    tx.bytes_done,
                    tx.bytes_total,
                    Some("EXEC_ERROR"),
                    Some(&detail),
                    now,
                    "failed",
                );
                self.cleanup_control(&tx.tx_id);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_tx(
        &self,
        tx_id: &str,
        control: &ActiveTxControl,
        state: TxState,
        cancellable: bool,
        progress_pct: f64,
        bytes_done: i64,
        bytes_total: i64,
        error_code: Option<&str>,
        error_detail: Option<&str>,
        now: i64,
        phase: &str,
    ) {
        let seq = control.next_seq();
        {
            let db = self
                .inner
                .state_db
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let _ = db.update_tx_state(
                tx_id,
                state,
                cancellable,
                progress_pct,
                bytes_done,
                bytes_total,
                error_code,
                error_detail,
                now,
            );
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.to_string(),
                seq,
                step_kind: phase.to_string(),
                state: state.as_str().to_string(),
                checkpoint_json: error_detail
                    .map(|d| serde_json::json!({ "detail": d }).to_string()),
                updated_at: now,
            });
        }
        self.emit_state_changed(
            tx_id,
            state,
            phase,
            progress_pct,
            bytes_done,
            bytes_total,
            error_detail.unwrap_or(""),
        );
    }

    fn cleanup_control(&self, tx_id: &str) {
        let mut controls = self
            .inner
            .controls
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        controls.remove(tx_id);
    }

    fn deny_prompts_for_tx(&self, tx_id: &str, reason: &str) {
        let matching: Vec<oneshot::Sender<PromptResponse>> = {
            let mut prompts = self.inner.prompts.lock().unwrap_or_else(|p| p.into_inner());
            let ids: Vec<String> = prompts
                .iter()
                .filter(|(_, p)| p.tx_id == tx_id)
                .map(|(k, _)| k.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| prompts.remove(&id).map(|e| e.responder))
                .collect()
        };
        for responder in matching {
            let _ = responder.send(PromptResponse {
                approved: false,
                reason: Some(reason.to_string()),
                raw_json: serde_json::json!({ "approved": false, "reason": reason }).to_string(),
            });
        }
    }

    fn record_prompt_step(
        &self,
        tx_id: &str,
        kind: &str,
        state: &str,
        checkpoint_json: Option<&str>,
    ) {
        let now = jiff::Timestamp::now().as_second();
        let seq = self.get_control(tx_id).map(|c| c.next_seq()).unwrap_or(1);
        let db = self
            .inner
            .state_db
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // Only record step if tx_id exists in tx_journal (respect foreign key constraint!).
        if db.get_tx(tx_id).ok().flatten().is_some() {
            let _ = db.record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx_id.to_string(),
                seq,
                step_kind: format!("prompt:{kind}"),
                state: state.to_string(),
                checkpoint_json: checkpoint_json.map(str::to_string),
                updated_at: now,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_state_changed(
        &self,
        tx_id: &str,
        state: TxState,
        phase: &str,
        progress_pct: f64,
        bytes_done: i64,
        bytes_total: i64,
        detail: &str,
    ) {
        let _ = self.inner.events_tx.send(TxBroadcastEvent::StateChanged {
            tx_id: tx_id.to_string(),
            state: state.as_str().to_string(),
            phase: phase.to_string(),
            progress_pct,
            bytes_done,
            bytes_total,
            detail: detail.to_string(),
        });
    }
}

// ============================================================================
// Production Backend Dispatcher (`RealBackendRunner`)
// ============================================================================

/// Production transaction runner dispatching across Flatpak, DNF5, `dev.boreal.Helper1`
/// (`bootc`, COPR, DNF history undo/rollback, sysext), `fwupd`, DevTools, and AppImage.
pub struct RealBackendRunner;

impl TxRunner for RealBackendRunner {
    fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
        Box::pin(async move { execute_real_transaction(ctx).await })
    }
}

async fn execute_real_transaction(ctx: TxExecutionContext) -> Result<TxExecOutcome> {
    let backend = ctx.tx.backend.trim().to_ascii_lowercase();
    let op = ctx.tx.operation.trim().to_ascii_lowercase();
    let spec = parse_targets_spec(&ctx.tx.targets_json);

    match backend.as_str() {
        "flatpak" | "flatpak-system" | "flatpak-user" => execute_flatpak_tx(&ctx, &op, &spec).await,
        "dnf5" | "rpm" | "dnf" => execute_dnf5_tx(&ctx, &op, &spec).await,
        "copr" => execute_copr_tx(&ctx, &op, &spec).await,
        "bootc" | "atomic" | "rpm-ostree" | "rpm_ostree" | "sysext" => {
            execute_atomic_tx(&ctx, &backend, &op, &spec).await
        }
        "fwupd" | "firmware" => execute_fwupd_tx(&ctx, &spec).await,
        "homebrew" | "brew" | "mise" | "distrobox" | "devtools" => {
            execute_devtools_tx(&ctx, &backend, &op, &spec).await
        }
        "appimage" => execute_appimage_tx(&ctx, &op, &spec).await,
        other => Ok(TxExecOutcome::Failed {
            code: "UNSUPPORTED_BACKEND".to_string(),
            detail: format!("unsupported backend '{other}'"),
        }),
    }
}

async fn execute_flatpak_tx(
    ctx: &TxExecutionContext,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    let fp = ctx.flatpak_backend();
    let scope = spec
        .scope
        .as_deref()
        .map(InstallScope::parse_str)
        .unwrap_or(ctx.tx.scope);
    let remote = spec.remote.as_deref().unwrap_or("flathub");

    if let Err(interrupted) = ctx.update_phase(
        TxState::Downloading,
        "downloading",
        true,
        15.0,
        0,
        0,
        "preparing flatpak operation",
    ) {
        return Ok(map_interrupted(interrupted));
    }

    match op {
        "install" => {
            let target = spec
                .targets
                .first()
                .ok_or_else(|| anyhow!("flatpak install requires at least one target"))?;
            if let Err(interrupted) = ctx.update_phase(
                TxState::Committing,
                "committing",
                false,
                60.0,
                0,
                0,
                &format!("installing {target} from {remote}"),
            ) {
                return Ok(map_interrupted(interrupted));
            }
            let out = fp.install(scope, remote, target).await?;
            Ok(TxExecOutcome::Committed {
                detail: if out.trim().is_empty() {
                    format!("installed {target} from {remote}")
                } else {
                    out.trim().to_string()
                },
                bytes_total: 0,
            })
        }
        "update" | "upgrade" => {
            let target = spec.targets.first().map(String::as_str);
            if let Err(interrupted) = ctx.update_phase(
                TxState::Committing,
                "committing",
                false,
                60.0,
                0,
                0,
                "updating flatpak apps",
            ) {
                return Ok(map_interrupted(interrupted));
            }
            let out = fp.update(scope, target).await?;
            Ok(TxExecOutcome::Committed {
                detail: if out.trim().is_empty() {
                    "updated flatpak apps".to_string()
                } else {
                    out.trim().to_string()
                },
                bytes_total: 0,
            })
        }
        "remove" | "uninstall" => {
            let target = spec
                .targets
                .first()
                .ok_or_else(|| anyhow!("flatpak remove requires at least one target"))?;
            if let Err(interrupted) = ctx.update_phase(
                TxState::Committing,
                "committing",
                false,
                60.0,
                0,
                0,
                &format!("removing {target}"),
            ) {
                return Ok(map_interrupted(interrupted));
            }
            let out = fp.uninstall(scope, target, spec.delete_data).await?;
            Ok(TxExecOutcome::Committed {
                detail: if out.trim().is_empty() {
                    format!("removed {target}")
                } else {
                    out.trim().to_string()
                },
                bytes_total: 0,
            })
        }
        "rollback" => {
            let target = spec
                .targets
                .first()
                .ok_or_else(|| anyhow!("flatpak rollback requires a target app id"))?;
            let commit = spec
                .commit
                .as_deref()
                .ok_or_else(|| anyhow!("flatpak rollback requires 'commit' hash"))?;
            if let Err(interrupted) = ctx.update_phase(
                TxState::Committing,
                "committing",
                false,
                60.0,
                0,
                0,
                &format!("rolling back {target} to commit {commit}"),
            ) {
                return Ok(map_interrupted(interrupted));
            }
            let out = fp.rollback_commit(scope, remote, target, commit).await?;
            if let Some(blocked) = &spec.blocked_version {
                let _ = fp.set_mask(scope, target, true).await;
                ctx.record_auto_mask("flatpak", target, commit, blocked);
            }
            Ok(TxExecOutcome::Committed {
                detail: if out.trim().is_empty() {
                    format!("rolled back {target} to {commit}")
                } else {
                    out.trim().to_string()
                },
                bytes_total: 0,
            })
        }
        "migrate" | "migrate_source" => {
            let from_app = spec
                .canonical_id
                .as_deref()
                .or_else(|| spec.targets.first().map(String::as_str))
                .ok_or_else(|| anyhow!("flatpak migrate requires canonical_id/target"))?;
            let to_app = spec.to_app_id.as_deref().unwrap_or(from_app);
            let from_remote = spec.from_remote.as_deref().unwrap_or("fedora");
            let to_remote = spec.to_remote.as_deref().unwrap_or("flathub");
            let mplan = fp.plan_migration(
                from_app,
                from_remote,
                to_app,
                to_remote,
                spec.installed_version.as_deref(),
                spec.target_version.as_deref(),
                scope,
            )?;
            if let Err(interrupted) = ctx.update_phase(
                TxState::Committing,
                "committing",
                false,
                50.0,
                0,
                mplan.source_data_bytes as i64,
                &format!("migrating {from_app} ({from_remote}) -> {to_app} ({to_remote})"),
            ) {
                return Ok(map_interrupted(interrupted));
            }
            let outcome = fp
                .execute_migration(
                    &mplan,
                    &MigrationExecOptions {
                        acknowledge_downgrade_risk: spec.acknowledge_downgrade_risk,
                        allow_while_running: spec.allow_while_running,
                        dry_run: spec.dry_run,
                    },
                )
                .await?;
            if outcome.succeeded {
                Ok(TxExecOutcome::Committed {
                    detail: outcome.summary,
                    bytes_total: mplan.source_data_bytes as i64,
                })
            } else {
                Ok(TxExecOutcome::Failed {
                    code: "MIGRATION_ROLLED_BACK".to_string(),
                    detail: outcome.summary,
                })
            }
        }
        other => Ok(TxExecOutcome::Failed {
            code: "UNSUPPORTED_OP".to_string(),
            detail: format!("unsupported flatpak operation '{other}'"),
        }),
    }
}

async fn execute_dnf5_tx(
    ctx: &TxExecutionContext,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    // Helper-delegated DNF5 history undo/rollback operations.
    if matches!(op, "undo" | "history_undo" | "dnf_undo") {
        let history_id = spec
            .history_id
            .ok_or_else(|| anyhow!("history_id required for DNF5 undo"))?;
        if let Err(interrupted) = ctx.update_phase(
            TxState::AwaitingAuth,
            "awaiting_auth",
            true,
            10.0,
            0,
            0,
            "delegating DNF5 undo to boreal-helper",
        ) {
            return Ok(map_interrupted(interrupted));
        }
        let job_path = ctx
            .helper()
            .dnf_history_undo_execute(history_id, spec.skip_unavailable, spec.ignore_extras)
            .await?;
        if let Err(interrupted) = ctx.update_phase(
            TxState::Committing,
            "committing",
            false,
            50.0,
            0,
            0,
            &format!("executing DNF5 history undo {history_id}"),
        ) {
            return Ok(map_interrupted(interrupted));
        }
        let status = ctx
            .helper()
            .wait_for_job(&job_path, DEFAULT_HELPER_JOB_TIMEOUT, None)
            .await?;
        return helper_status_to_outcome(status, false);
    }

    if matches!(op, "rollback" | "history_rollback" | "dnf_rollback") {
        let history_id = spec
            .history_id
            .ok_or_else(|| anyhow!("history_id required for DNF5 rollback"))?;
        if let Err(interrupted) = ctx.update_phase(
            TxState::AwaitingAuth,
            "awaiting_auth",
            true,
            10.0,
            0,
            0,
            "delegating DNF5 rollback to boreal-helper",
        ) {
            return Ok(map_interrupted(interrupted));
        }
        let job_path = ctx
            .helper()
            .dnf_history_rollback_execute(history_id)
            .await?;
        if let Err(interrupted) = ctx.update_phase(
            TxState::Committing,
            "committing",
            false,
            50.0,
            0,
            0,
            &format!("executing DNF5 history rollback {history_id}"),
        ) {
            return Ok(map_interrupted(interrupted));
        }
        let status = ctx
            .helper()
            .wait_for_job(&job_path, DEFAULT_HELPER_JOB_TIMEOUT, None)
            .await?;
        return helper_status_to_outcome(status, false);
    }

    let dnf5 = Dnf5Backend::new();
    let operation = parse_tx_operation(
        op,
        spec.offline || ctx.tx.lane == UpdateLane::Lane2OfflineReboot,
    );
    let offline = spec.offline || operation == TxOperation::OfflineUpgrade;

    // Enforce dnf5#2997 guard: prompt user if a live RPM tx would invalidate a staged offline tx.
    if !offline
        && dnf5
            .offline_status()
            .await
            .map(|s| s.pending)
            .unwrap_or(false)
    {
        let payload = serde_json::json!({
            "reason": "A dnf5 offline update is already staged (`Offline.get_status().pending == true`). Proceeding with a live RPM transaction will invalidate the staged offline update.",
            "targets": spec.targets,
        })
        .to_string();
        let decision = ctx
            .request_prompt(
                prompt_kind::OFFLINE_SYMLINK_COLLISION,
                &payload,
                ctx.prompt_timeout(),
            )
            .await;
        if !decision.approved() {
            return Ok(TxExecOutcome::Canceled {
                detail: "aborted live RPM transaction to preserve staged offline update"
                    .to_string(),
            });
        }
    }

    if let Err(interrupted) = ctx.update_phase(
        TxState::Resolving,
        "resolving",
        true,
        10.0,
        0,
        0,
        "resolving RPM transaction with dnf5daemon",
    ) {
        return Ok(map_interrupted(interrupted));
    }

    let tx_req = TxRequest {
        targets: spec.targets.clone(),
        operation,
        scope: InstallScope::System,
        allow_erasing: spec.allow_erasing,
        install_weak_deps: None,
        clean_requirements_on_remove: None,
        offline,
        download_only: spec.download_only,
        repo_ids: Vec::new(),
        skip_broken: spec.skip_broken,
        skip_unavailable: spec.skip_unavailable,
    };

    let plan = match dnf5.plan(&tx_req).await {
        Ok(p) => p,
        Err(failure) => {
            return Ok(TxExecOutcome::Failed {
                code: "SOLVER_FAILED".to_string(),
                detail: failure.summary,
            });
        }
    };

    let (progress_tx, mut progress_rx) = mpsc::channel::<TxProgress>(32);
    let (prompt_tx, mut prompt_rx) = mpsc::channel::<TxPrompt>(8);

    let ctx_prog = ctx.clone();
    let progress_task = tokio::spawn(async move {
        while let Some(ev) = progress_rx.recv().await {
            let st = match ev.phase.as_str() {
                "downloading" => TxState::Downloading,
                "staging" => TxState::Staging,
                "committing" => TxState::Committing,
                "staged_reboot" => TxState::StagedReboot,
                "committed" => TxState::PostVerify,
                _ => TxState::Downloading,
            };
            let _ = ctx_prog.update_phase(
                st,
                &ev.phase,
                ev.cancellable,
                ev.progress_pct,
                ev.bytes_done as i64,
                ev.bytes_total as i64,
                &ev.message,
            );
        }
    });

    let ctx_prompt = ctx.clone();
    let prompt_task = tokio::spawn(async move {
        while let Some(pr) = prompt_rx.recv().await {
            let kind = if pr.prompt_kind == "gpg_key" {
                prompt_kind::REPO_KEY_IMPORT_REQUEST
            } else {
                pr.prompt_kind.as_str()
            };
            let payload = serde_json::to_string(&pr).unwrap_or_else(|_| "{}".to_string());
            let _ = ctx_prompt
                .request_prompt(kind, &payload, ctx_prompt.prompt_timeout())
                .await;
        }
    });

    let res = dnf5
        .execute(&plan, progress_tx, prompt_tx, ctx.cancel.clone())
        .await;
    let _ = progress_task.await;
    let _ = prompt_task.await;

    match res {
        Ok(outcome) => {
            if outcome.staged_for_reboot {
                ctx.record_boot_coordination("dnf5", "offline_upgrade_applied", 1);
                Ok(TxExecOutcome::StagedReboot {
                    detail: outcome.summary,
                    bytes_total: plan.total_download_bytes as i64,
                })
            } else {
                Ok(TxExecOutcome::Committed {
                    detail: outcome.summary,
                    bytes_total: plan.total_download_bytes as i64,
                })
            }
        }
        Err(err) => {
            if ctx.is_pause_requested() {
                Ok(TxExecOutcome::Paused {
                    detail: "paused during dnf5 download".to_string(),
                })
            } else if ctx.is_cancel_requested() {
                Ok(TxExecOutcome::Canceled {
                    detail: "canceled by client".to_string(),
                })
            } else {
                Ok(TxExecOutcome::Failed {
                    code: "DNF5_EXEC_FAILED".to_string(),
                    detail: err.to_string(),
                })
            }
        }
    }
}

async fn execute_copr_tx(
    ctx: &TxExecutionContext,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    let owner_project = spec
        .owner_project
        .as_deref()
        .or_else(|| spec.targets.first().map(String::as_str))
        .ok_or_else(|| anyhow!("COPR operation requires owner/project"))?;
    let enabled = spec
        .enabled
        .unwrap_or(op != "copr_disable" && op != "disable");

    if let Err(interrupted) = ctx.update_phase(
        TxState::AwaitingAuth,
        "awaiting_auth",
        true,
        10.0,
        0,
        0,
        &format!("requesting boreal-helper COPR change for {owner_project}"),
    ) {
        return Ok(map_interrupted(interrupted));
    }
    let job_path = ctx.helper().dnf_copr_set(owner_project, enabled).await?;
    if let Err(interrupted) = ctx.update_phase(
        TxState::Committing,
        "committing",
        false,
        55.0,
        0,
        0,
        &format!("applying COPR {owner_project} (enabled={enabled})"),
    ) {
        return Ok(map_interrupted(interrupted));
    }
    let status = ctx
        .helper()
        .wait_for_job(&job_path, DEFAULT_HELPER_JOB_TIMEOUT, None)
        .await?;
    helper_status_to_outcome(status, false)
}

async fn execute_atomic_tx(
    ctx: &TxExecutionContext,
    backend: &str,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    if backend == "sysext" || op == "sysext_refresh" {
        let action = spec.action.as_deref().unwrap_or("refresh");
        if let Err(interrupted) = ctx.update_phase(
            TxState::Committing,
            "committing",
            false,
            50.0,
            0,
            0,
            &format!("running systemd-sysext {action}"),
        ) {
            return Ok(map_interrupted(interrupted));
        }
        let (ok, detail) = ctx.helper().sysext_refresh(action).await?;
        return if ok {
            Ok(TxExecOutcome::Committed {
                detail,
                bytes_total: 0,
            })
        } else {
            Ok(TxExecOutcome::Failed {
                code: "SYSEXT_FAILED".to_string(),
                detail,
            })
        };
    }

    if let Err(interrupted) = ctx.update_phase(
        TxState::AwaitingAuth,
        "awaiting_auth",
        true,
        10.0,
        0,
        0,
        &format!("delegating atomic {op} to boreal-helper"),
    ) {
        return Ok(map_interrupted(interrupted));
    }

    let job_path = match op {
        "upgrade" | "offline_upgrade" | "bootc_upgrade" => {
            ctx.helper().bootc_upgrade(spec.download_only).await?
        }
        "switch" | "bootc_switch" => {
            let image_ref = spec
                .image_ref
                .as_deref()
                .or_else(|| spec.targets.first().map(String::as_str))
                .ok_or_else(|| anyhow!("bootc switch requires image_ref"))?;
            let validated = validate_oci_registry_ref(image_ref)?;
            ctx.helper().bootc_switch(validated).await?
        }
        "rollback" | "bootc_rollback" => ctx.helper().bootc_rollback().await?,
        other => bail!("unsupported atomic operation '{other}'"),
    };

    if let Err(interrupted) = ctx.update_phase(
        TxState::Committing,
        "committing",
        false,
        55.0,
        0,
        0,
        &format!("staging bootc {op}"),
    ) {
        return Ok(map_interrupted(interrupted));
    }

    let status = ctx
        .helper()
        .wait_for_job(&job_path, DEFAULT_HELPER_JOB_TIMEOUT, None)
        .await?;
    let staged_reboot = !spec.download_only;
    if status.ok && staged_reboot {
        ctx.record_boot_coordination("bootc", op, 1);
    }
    helper_status_to_outcome(status, staged_reboot)
}

async fn execute_fwupd_tx(ctx: &TxExecutionContext, spec: &PlanSpec) -> Result<TxExecOutcome> {
    let fw = FwupdBackend::new();
    let gate = fw.check_battery_gate().await?;
    if !gate.allowed {
        return Ok(TxExecOutcome::Failed {
            code: "BATTERY_GATE_BLOCKED".to_string(),
            detail: gate
                .block_reason
                .unwrap_or_else(|| "firmware battery gate blocked update".to_string()),
        });
    }

    if gate.tpm2_luks_detected {
        let payload = serde_json::json!({
            "device_id": spec.device_id,
            "advisory": gate.tpm2_luks_advisory,
        })
        .to_string();
        let decision = ctx
            .request_prompt(
                prompt_kind::FWUPD_DEVICE_REQUEST,
                &payload,
                ctx.prompt_timeout(),
            )
            .await;
        if !decision.approved() {
            return Ok(TxExecOutcome::Canceled {
                detail: "firmware update canceled/denied at device safety prompt".to_string(),
            });
        }
    }

    let device_id = spec
        .device_id
        .as_deref()
        .or_else(|| spec.targets.first().map(String::as_str))
        .ok_or_else(|| anyhow!("fwupd install requires device_id"))?;
    let cab_path = spec
        .cab_path
        .as_deref()
        .ok_or_else(|| anyhow!("fwupd install requires cab_path"))?;

    if let Err(interrupted) = ctx.update_phase(
        TxState::Committing,
        "committing",
        false,
        60.0,
        0,
        0,
        &format!("flashing firmware for device {device_id}"),
    ) {
        return Ok(map_interrupted(interrupted));
    }

    fw.install_update(device_id, PathBuf::from(cab_path).as_path())
        .await?;
    ctx.record_boot_coordination("fwupd", device_id, 2);
    Ok(TxExecOutcome::StagedReboot {
        detail: format!("staged firmware update for device {device_id}"),
        bytes_total: 0,
    })
}

async fn execute_devtools_tx(
    ctx: &TxExecutionContext,
    backend: &str,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    let dt = DevToolsBackend::new();
    let provider = spec.provider.as_deref().unwrap_or(if backend == "mise" {
        "mise"
    } else {
        "homebrew"
    });
    let target = spec
        .targets
        .first()
        .ok_or_else(|| anyhow!("devtool operation requires a target name"))?;

    if let Err(interrupted) = ctx.update_phase(
        TxState::Committing,
        "committing",
        false,
        50.0,
        0,
        0,
        &format!("{provider} {op} {target}"),
    ) {
        return Ok(map_interrupted(interrupted));
    }

    let out = match op {
        "install" => dt.install_tool(provider, target).await?,
        "remove" | "uninstall" => dt.remove_tool(provider, target).await?,
        other => bail!("unsupported devtool operation '{other}'"),
    };
    Ok(TxExecOutcome::Committed {
        detail: out.trim().to_string(),
        bytes_total: 0,
    })
}

async fn execute_appimage_tx(
    ctx: &TxExecutionContext,
    op: &str,
    spec: &PlanSpec,
) -> Result<TxExecOutcome> {
    let ai = LocalAppImageBackend::new();
    let target = spec
        .appimage_path
        .as_deref()
        .or_else(|| spec.targets.first().map(String::as_str))
        .ok_or_else(|| anyhow!("appimage operation requires target path or id"))?;

    if let Err(interrupted) = ctx.update_phase(
        TxState::Committing,
        "committing",
        false,
        50.0,
        0,
        0,
        &format!("appimage {op} {target}"),
    ) {
        return Ok(map_interrupted(interrupted));
    }

    match op {
        "install" | "integrate" => {
            let managed = ai
                .integrate(
                    PathBuf::from(target).as_path(),
                    &AppImageIntegrateOptions {
                        display_name: spec.display_name.clone(),
                        expected_sha256: spec.expected_sha256.clone(),
                        ..Default::default()
                    },
                )
                .await?;
            Ok(TxExecOutcome::Committed {
                detail: format!("integrated AppImage '{}' ({})", managed.name, managed.id),
                bytes_total: managed.disk_bytes as i64,
            })
        }
        "remove" | "uninstall" => {
            let removed = ai.uninstall(target, spec.delete_data).await?;
            Ok(TxExecOutcome::Committed {
                detail: if removed {
                    format!("removed AppImage '{target}'")
                } else {
                    format!("AppImage '{target}' was not installed")
                },
                bytes_total: 0,
            })
        }
        other => bail!("unsupported appimage operation '{other}'"),
    }
}

fn helper_status_to_outcome(
    status: crate::helper_client::HelperJobStatus,
    staged_reboot: bool,
) -> Result<TxExecOutcome> {
    if status.ok {
        let detail = if !status.stdout.trim().is_empty() {
            status.stdout.trim().to_string()
        } else {
            "helper job succeeded".to_string()
        };
        if staged_reboot {
            Ok(TxExecOutcome::StagedReboot {
                detail,
                bytes_total: 0,
            })
        } else {
            Ok(TxExecOutcome::Committed {
                detail,
                bytes_total: 0,
            })
        }
    } else {
        Ok(TxExecOutcome::Failed {
            code: format!("HELPER_EXIT_{}", status.exit_code),
            detail: if !status.error.trim().is_empty() {
                status.error
            } else {
                status.stderr
            },
        })
    }
}

fn map_interrupted(interrupted: PhaseInterrupted) -> TxExecOutcome {
    match interrupted {
        PhaseInterrupted::Paused => TxExecOutcome::Paused {
            detail: "paused before commit phase".to_string(),
        },
        PhaseInterrupted::Canceled => TxExecOutcome::Canceled {
            detail: "canceled before commit phase".to_string(),
        },
    }
}

fn parse_targets_spec(targets_json: &str) -> PlanSpec {
    if let Ok(arr) = serde_json::from_str::<Vec<String>>(targets_json) {
        return PlanSpec {
            targets: arr,
            ..Default::default()
        };
    }
    serde_json::from_str::<PlanSpec>(targets_json).unwrap_or_default()
}

fn parse_tx_operation(op: &str, offline: bool) -> TxOperation {
    match op.trim().to_ascii_lowercase().as_str() {
        "install" => TxOperation::Install,
        "remove" | "uninstall" => TxOperation::Remove,
        "downgrade" | "rollback" => TxOperation::Downgrade,
        "reinstall" => TxOperation::Reinstall,
        "distro_sync" | "distro-sync" => TxOperation::DistroSync,
        "offline_upgrade" | "offline-upgrade" => TxOperation::OfflineUpgrade,
        "upgrade" | "update" if offline => TxOperation::OfflineUpgrade,
        "upgrade" | "update" => TxOperation::Upgrade,
        _ => TxOperation::Install,
    }
}

fn infer_backend_for_op(op: &str) -> String {
    match op {
        "migrate" | "migrate_source" => "flatpak".to_string(),
        "copr_enable" | "copr_disable" | "copr_set" => "copr".to_string(),
        "bootc_upgrade" | "bootc_switch" | "bootc_rollback" | "switch" => "bootc".to_string(),
        "sysext_refresh" => "sysext".to_string(),
        "firmware_update" => "fwupd".to_string(),
        _ => "dnf5".to_string(),
    }
}

fn infer_lane(backend: &str, op: &str, targets_json: &str) -> UpdateLane {
    let b = backend.to_ascii_lowercase();
    let o = op.to_ascii_lowercase();
    let spec = parse_targets_spec(targets_json);
    if spec.offline
        || o == "offline_upgrade"
        || o == "offline-upgrade"
        || matches!(b.as_str(), "bootc" | "rpm_ostree" | "rpm-ostree" | "atomic")
    {
        UpdateLane::Lane2OfflineReboot
    } else {
        UpdateLane::Lane1Live
    }
}

/// Convenience helper for mapping `BTreeMap` metadata to prompt JSON.
pub fn prompt_payload_json(title: &str, detail: &str, meta: BTreeMap<String, String>) -> String {
    serde_json::json!({
        "title": title,
        "detail": detail,
        "metadata": meta,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::BorealPaths;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;
    use tokio::sync::{Barrier, Notify};

    fn make_test_executor(
        runner: Arc<dyn TxRunner>,
        prompt_timeout: Duration,
    ) -> (TempDir, TxExecutor, Arc<IdleTracker>) {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let db = StateDb::open(&paths).unwrap();
        let idle = Arc::new(IdleTracker::new(Duration::from_millis(80)));
        let exec = TxExecutor::with_runner(
            Arc::new(Mutex::new(db)),
            Arc::clone(&idle),
            HelperClient::unavailable(),
            None,
            "test-boot-id".to_string(),
            prompt_timeout,
            runner,
        );
        (tmp, exec, idle)
    }

    async fn wait_for_tx_state(exec: &TxExecutor, tx_id: &str, target: TxState) -> TxRecord {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(rec) = exec.get_tx(tx_id).unwrap()
                && rec.state == target
            {
                return rec;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for tx {tx_id} to reach state {:?}; current={:?}",
                target,
                exec.get_tx(tx_id).unwrap().map(|t| t.state)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    struct RecordingOrderRunner {
        started: Arc<Mutex<Vec<String>>>,
        gate: Arc<Notify>,
        gated_first: Arc<AtomicBool>,
        first_entered: Arc<Notify>,
    }

    impl TxRunner for RecordingOrderRunner {
        fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
            let started = Arc::clone(&self.started);
            let gate = Arc::clone(&self.gate);
            let gated_first = Arc::clone(&self.gated_first);
            let first_entered = Arc::clone(&self.first_entered);
            Box::pin(async move {
                started.lock().unwrap().push(ctx.tx.targets_json.clone());
                let _ = ctx.update_phase(
                    TxState::Downloading,
                    "downloading",
                    true,
                    50.0,
                    10,
                    20,
                    "working",
                );
                if gated_first.swap(false, Ordering::SeqCst) {
                    first_entered.notify_one();
                    gate.notified().await;
                }
                Ok(TxExecOutcome::Committed {
                    detail: "done".to_string(),
                    bytes_total: 20,
                })
            })
        }
    }

    #[tokio::test]
    async fn priority_ordering_interactive_beats_background_and_reorder_queue_works() {
        let started = Arc::new(Mutex::new(Vec::<String>::new()));
        let gate = Arc::new(Notify::new());
        let first_entered = Arc::new(Notify::new());
        let runner = Arc::new(RecordingOrderRunner {
            started: Arc::clone(&started),
            gate: Arc::clone(&gate),
            gated_first: Arc::new(AtomicBool::new(true)),
            first_entered: Arc::clone(&first_entered),
        });

        let (_tmp, exec, _idle) = make_test_executor(runner, Duration::from_secs(2));

        // 1. Occupy `dnf5` domain with a blocker job so subsequent jobs queue deterministically.
        let blocker = exec
            .enqueue(EnqueueRequest {
                backend: "dnf5".to_string(),
                operation: "install".to_string(),
                scope: InstallScope::System,
                priority: priority::NORMAL,
                targets_json: "[\"blocker\"]".to_string(),
                lane: None,
                resolved_plan_json: None,
                pre_snapshot_ref: None,
            })
            .unwrap();
        first_entered.notified().await;

        // 2. Enqueue Background (30) FIRST, then Interactive (0) SECOND in the SAME `dnf5` domain.
        let bg = exec
            .enqueue(EnqueueRequest {
                backend: "dnf5".to_string(),
                operation: "install".to_string(),
                scope: InstallScope::System,
                priority: priority::BACKGROUND,
                targets_json: "[\"bg-low\"]".to_string(),
                lane: None,
                resolved_plan_json: None,
                pre_snapshot_ref: None,
            })
            .unwrap();
        let fg = exec
            .enqueue(EnqueueRequest {
                backend: "dnf5".to_string(),
                operation: "install".to_string(),
                scope: InstallScope::System,
                priority: priority::INTERACTIVE,
                targets_json: "[\"fg-interactive\"]".to_string(),
                lane: None,
                resolved_plan_json: None,
                pre_snapshot_ref: None,
            })
            .unwrap();

        // Release blocker -> Interactive (0) MUST execute BEFORE Background (30)!
        gate.notify_one();
        wait_for_tx_state(&exec, &blocker.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &fg.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &bg.tx_id, TxState::Committed).await;

        assert_eq!(
            *started.lock().unwrap(),
            vec![
                "[\"blocker\"]".to_string(),
                "[\"fg-interactive\"]".to_string(),
                "[\"bg-low\"]".to_string(),
            ]
        );

        // 3. Test atomic `reorder_queue`: pause auto-dispatch, enqueue A(0), B(10), C(30),
        //    reorder to [C, B, A], then dispatch and verify execution order is strictly [C, B, A]!
        started.lock().unwrap().clear();
        exec.set_auto_dispatch(false);
        let a = exec
            .enqueue(EnqueueRequest {
                priority: priority::INTERACTIVE,
                ..EnqueueRequest::simple("dnf5", "install", "[\"A\"]")
            })
            .unwrap();
        let b = exec
            .enqueue(EnqueueRequest {
                priority: priority::USER_UPDATE,
                ..EnqueueRequest::simple("dnf5", "install", "[\"B\"]")
            })
            .unwrap();
        let c = exec
            .enqueue(EnqueueRequest {
                priority: priority::BACKGROUND,
                ..EnqueueRequest::simple("dnf5", "install", "[\"C\"]")
            })
            .unwrap();

        assert!(
            exec.reorder_queue(&[c.tx_id.clone(), b.tx_id.clone(), a.tx_id.clone()])
                .unwrap()
        );
        assert_eq!(exec.get_tx(&c.tx_id).unwrap().unwrap().priority, 0);
        assert_eq!(exec.get_tx(&b.tx_id).unwrap().unwrap().priority, 1);
        assert_eq!(exec.get_tx(&a.tx_id).unwrap().unwrap().priority, 2);

        exec.set_auto_dispatch(true);
        wait_for_tx_state(&exec, &c.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &b.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &a.tx_id, TxState::Committed).await;

        assert_eq!(
            *started.lock().unwrap(),
            vec![
                "[\"C\"]".to_string(),
                "[\"B\"]".to_string(),
                "[\"A\"]".to_string(),
            ]
        );
    }

    struct DomainConcurrencyRunner {
        cross_domain_barrier: Arc<Barrier>,
        dnf5_active: Arc<AtomicUsize>,
        dnf5_max_concurrent: Arc<AtomicUsize>,
    }

    impl TxRunner for DomainConcurrencyRunner {
        fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
            let barrier = Arc::clone(&self.cross_domain_barrier);
            let dnf5_active = Arc::clone(&self.dnf5_active);
            let dnf5_max = Arc::clone(&self.dnf5_max_concurrent);
            Box::pin(async move {
                match LockDomain::for_tx(&ctx.tx) {
                    LockDomain::FlatpakSystem | LockDomain::Homebrew => {
                        // Both distinct domains MUST reach this barrier simultaneously to proceed!
                        barrier.wait().await;
                    }
                    LockDomain::Dnf5 => {
                        let cur = dnf5_active.fetch_add(1, Ordering::SeqCst) + 1;
                        dnf5_max.fetch_max(cur, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        dnf5_active.fetch_sub(1, Ordering::SeqCst);
                    }
                    _ => {}
                }
                Ok(TxExecOutcome::Committed {
                    detail: "ok".to_string(),
                    bytes_total: 0,
                })
            })
        }
    }

    #[tokio::test]
    async fn distinct_domains_run_concurrently_while_same_domain_serializes() {
        let dnf5_active = Arc::new(AtomicUsize::new(0));
        let dnf5_max = Arc::new(AtomicUsize::new(0));
        let runner = Arc::new(DomainConcurrencyRunner {
            cross_domain_barrier: Arc::new(Barrier::new(2)),
            dnf5_active: Arc::clone(&dnf5_active),
            dnf5_max_concurrent: Arc::clone(&dnf5_max),
        });

        let (_tmp, exec, _idle) = make_test_executor(runner, Duration::from_secs(2));

        // 1. Enqueue flatpak-system + homebrew: the 2-party Barrier ONLY completes if BOTH
        //    execute concurrently at the exact same instant!
        let fp = exec
            .enqueue(EnqueueRequest::simple(
                "flatpak-system",
                "install",
                "[\"org.mozilla.firefox\"]",
            ))
            .unwrap();
        let brew = exec
            .enqueue(EnqueueRequest::simple(
                "homebrew",
                "install",
                "[\"ripgrep\"]",
            ))
            .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            wait_for_tx_state(&exec, &fp.tx_id, TxState::Committed).await;
            wait_for_tx_state(&exec, &brew.tx_id, TxState::Committed).await;
        })
        .await
        .expect("distinct domains flatpak-system and homebrew failed to run concurrently!");

        // 2. Enqueue 3 jobs in the SAME `dnf5` domain: max concurrency MUST remain strictly 1!
        let d1 = exec
            .enqueue(EnqueueRequest::simple("dnf5", "install", "[\"pkg1\"]"))
            .unwrap();
        let d2 = exec
            .enqueue(EnqueueRequest::simple("dnf5", "install", "[\"pkg2\"]"))
            .unwrap();
        let d3 = exec
            .enqueue(EnqueueRequest::simple("dnf5", "install", "[\"pkg3\"]"))
            .unwrap();

        wait_for_tx_state(&exec, &d1.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &d2.tx_id, TxState::Committed).await;
        wait_for_tx_state(&exec, &d3.tx_id, TxState::Committed).await;
        assert_eq!(
            dnf5_max.load(Ordering::SeqCst),
            1,
            "dnf5 domain must serialize strictly to 1 active job"
        );
    }

    struct PhaseAwareRunner {
        in_downloading: Arc<Notify>,
        in_committing: Arc<Notify>,
        release_commit: Arc<Notify>,
    }

    impl TxRunner for PhaseAwareRunner {
        fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
            let in_downloading = Arc::clone(&self.in_downloading);
            let in_committing = Arc::clone(&self.in_committing);
            let release_commit = Arc::clone(&self.release_commit);
            Box::pin(async move {
                if ctx.tx.targets_json.contains("cancel-during-download") {
                    if let Err(i) = ctx.update_phase(
                        TxState::Downloading,
                        "downloading",
                        true,
                        25.0,
                        256,
                        1024,
                        "downloading packages",
                    ) {
                        return Ok(map_interrupted(i));
                    }
                    in_downloading.notify_one();
                    ctx.cancel.cancelled().await;
                    return Ok(TxExecOutcome::Canceled {
                        detail: "canceled in downloading phase".to_string(),
                    });
                }

                if let Err(i) = ctx.update_phase(
                    TxState::Committing,
                    "committing",
                    false,
                    80.0,
                    1024,
                    1024,
                    "writing rpmdb",
                ) {
                    return Ok(map_interrupted(i));
                }
                in_committing.notify_one();
                release_commit.notified().await;
                Ok(TxExecOutcome::Committed {
                    detail: "atomic commit finished".to_string(),
                    bytes_total: 1024,
                })
            })
        }
    }

    #[tokio::test]
    async fn phase_aware_cancellation_allows_downloading_and_refuses_committing() {
        let in_downloading = Arc::new(Notify::new());
        let in_committing = Arc::new(Notify::new());
        let release_commit = Arc::new(Notify::new());
        let runner = Arc::new(PhaseAwareRunner {
            in_downloading: Arc::clone(&in_downloading),
            in_committing: Arc::clone(&in_committing),
            release_commit: Arc::clone(&release_commit),
        });

        let (_tmp, exec, _idle) = make_test_executor(runner, Duration::from_secs(2));
        let mut events = exec.subscribe();

        // 1. Canceling in Downloading phase succeeds cleanly.
        let dl_tx = exec
            .enqueue(EnqueueRequest::simple(
                "dnf5",
                "install",
                "[\"cancel-during-download\"]",
            ))
            .unwrap();
        in_downloading.notified().await;
        let (ok, msg) = exec.cancel(&dl_tx.tx_id).unwrap();
        assert!(ok, "expected cancel in Downloading to succeed: {msg}");
        let rec = wait_for_tx_state(&exec, &dl_tx.tx_id, TxState::Canceled).await;
        assert!(!rec.phase_cancellable);

        // 2. Canceling in Committing phase (phase_cancellable == false) MUST be refused!
        let commit_tx = exec
            .enqueue(EnqueueRequest::simple(
                "flatpak",
                "install",
                "[\"commit-phase-app\"]",
            ))
            .unwrap();
        in_committing.notified().await;
        let rec_mid = exec.get_tx(&commit_tx.tx_id).unwrap().unwrap();
        assert_eq!(rec_mid.state, TxState::Committing);
        assert!(!rec_mid.phase_cancellable);

        let (cancel_ok, reason) = exec.cancel(&commit_tx.tx_id).unwrap();
        assert!(!cancel_ok, "cancel must be refused during Committing");
        assert!(
            reason.contains("non-cancellable") && reason.contains("committing"),
            "unexpected refusal reason: {reason}"
        );

        // Pause must ALSO be refused during Committing.
        let (pause_ok, pause_reason) = exec.pause(&commit_tx.tx_id).unwrap();
        assert!(!pause_ok);
        assert!(pause_reason.contains("non-cancellable"));

        release_commit.notify_one();
        wait_for_tx_state(&exec, &commit_tx.tx_id, TxState::Committed).await;

        // Verify StateChanged broadcast events were emitted.
        let mut saw_committing = false;
        let mut saw_committed = false;
        while let Ok(ev) = events.try_recv() {
            if let TxBroadcastEvent::StateChanged { tx_id, state, .. } = ev
                && tx_id == commit_tx.tx_id
            {
                if state == "committing" {
                    saw_committing = true;
                }
                if state == "committed" {
                    saw_committed = true;
                }
            }
        }
        assert!(saw_committing && saw_committed);
    }

    struct PauseResumeRunner {
        attempts: Arc<AtomicUsize>,
        entered_first: Arc<Notify>,
    }

    impl TxRunner for PauseResumeRunner {
        fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
            let attempts = Arc::clone(&self.attempts);
            let entered_first = Arc::clone(&self.entered_first);
            Box::pin(async move {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                if let Err(i) = ctx.update_phase(
                    TxState::Downloading,
                    "downloading",
                    true,
                    30.0,
                    300,
                    1000,
                    &format!("attempt {attempt}"),
                ) {
                    return Ok(map_interrupted(i));
                }
                if attempt == 1 {
                    entered_first.notify_one();
                    ctx.cancel.cancelled().await;
                    return Ok(TxExecOutcome::Paused {
                        detail: "paused on attempt 1".to_string(),
                    });
                }
                Ok(TxExecOutcome::Committed {
                    detail: "completed on attempt 2".to_string(),
                    bytes_total: 1000,
                })
            })
        }
    }

    #[tokio::test]
    async fn pause_and_resume_transitions_persist_in_state_db() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let entered_first = Arc::new(Notify::new());
        let runner = Arc::new(PauseResumeRunner {
            attempts: Arc::clone(&attempts),
            entered_first: Arc::clone(&entered_first),
        });

        let (_tmp, exec, _idle) = make_test_executor(runner, Duration::from_secs(2));
        let tx = exec
            .enqueue(EnqueueRequest::simple(
                "flatpak",
                "update",
                "[\"org.test.App\"]",
            ))
            .unwrap();
        entered_first.notified().await;

        let (paused, msg) = exec.pause(&tx.tx_id).unwrap();
        assert!(paused, "pause failed: {msg}");
        let rec_paused = exec.get_tx(&tx.tx_id).unwrap().unwrap();
        assert_eq!(rec_paused.state, TxState::Paused);

        // Give first attempt a moment to unwind cleanly and verify it did NOT overwrite Paused!
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            exec.get_tx(&tx.tx_id).unwrap().unwrap().state,
            TxState::Paused
        );

        // Resume -> re-queues and completes on attempt 2!
        let (resumed, msg2) = exec.resume(&tx.tx_id).unwrap();
        assert!(resumed, "resume failed: {msg2}");
        wait_for_tx_state(&exec, &tx.tx_id, TxState::Committed).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let steps = exec.list_tx_steps(&tx.tx_id).unwrap();
        assert!(steps.iter().any(|s| s.step_kind == "paused"));
        assert!(steps.iter().any(|s| s.step_kind == "resumed"));
    }

    struct PromptRunner {
        decision_out: Arc<Mutex<Option<PromptDecision>>>,
    }

    impl TxRunner for PromptRunner {
        fn execute(&self, ctx: TxExecutionContext) -> BoxFuture<'static, Result<TxExecOutcome>> {
            let decision_out = Arc::clone(&self.decision_out);
            Box::pin(async move {
                let payload = serde_json::json!({
                    "key_id": "FEDORA-45-TEST",
                    "fingerprint": "ABCD1234",
                })
                .to_string();
                let decision = ctx
                    .request_prompt(
                        prompt_kind::REPO_KEY_IMPORT_REQUEST,
                        &payload,
                        ctx.prompt_timeout(),
                    )
                    .await;
                let approved = decision.approved();
                *decision_out.lock().unwrap() = Some(decision);
                if approved {
                    Ok(TxExecOutcome::Committed {
                        detail: "key approved and committed".to_string(),
                        bytes_total: 0,
                    })
                } else {
                    Ok(TxExecOutcome::Canceled {
                        detail: "key import denied".to_string(),
                    })
                }
            })
        }
    }

    #[tokio::test]
    async fn interactive_prompt_approval_and_fail_closed_timeout_and_idle_guard() {
        // 1. Approval path + IdleTracker guard verification while prompt is pending.
        let decision_out = Arc::new(Mutex::new(None));
        let runner = Arc::new(PromptRunner {
            decision_out: Arc::clone(&decision_out),
        });
        let (_tmp, exec, idle) = make_test_executor(runner, Duration::from_secs(5));
        let mut events = exec.subscribe();

        let tx = exec
            .enqueue(EnqueueRequest::simple(
                "dnf5",
                "install",
                "[\"signed-pkg\"]",
            ))
            .unwrap();

        let prompt_id = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(TxBroadcastEvent::PromptRequired {
                    tx_id,
                    prompt_id,
                    kind,
                    ..
                }) = events.recv().await
                    && tx_id == tx.tx_id
                {
                    assert_eq!(kind, prompt_kind::REPO_KEY_IMPORT_REQUEST);
                    return prompt_id;
                }
            }
        })
        .await
        .expect("expected PromptRequired event");

        // Wait longer than IdleTracker timeout (80ms) while prompt is pending: active_jobs > 0!
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            idle.active_jobs() >= 1,
            "IdleTracker must keep active_jobs >= 1 while waiting on user prompt"
        );
        assert!(
            !idle.should_exit_at(std::time::Instant::now()),
            "boreald must NEVER exit idle while waiting on a user prompt"
        );

        assert!(exec.respond_prompt(&prompt_id, r#"{"approved": true}"#));
        // Second response for same prompt_id must return false.
        assert!(!exec.respond_prompt(&prompt_id, r#"{"approved": true}"#));

        wait_for_tx_state(&exec, &tx.tx_id, TxState::Committed).await;
        assert!(decision_out.lock().unwrap().as_ref().unwrap().approved());

        // 2. Timeout fail-closed denial path.
        let timeout_decision = Arc::new(Mutex::new(None));
        let timeout_runner = Arc::new(PromptRunner {
            decision_out: Arc::clone(&timeout_decision),
        });
        let (_tmp2, exec2, _idle2) = make_test_executor(timeout_runner, Duration::from_millis(80));
        let tx2 = exec2
            .enqueue(EnqueueRequest::simple(
                "dnf5",
                "install",
                "[\"timeout-pkg\"]",
            ))
            .unwrap();

        wait_for_tx_state(&exec2, &tx2.tx_id, TxState::Canceled).await;
        assert_eq!(
            *timeout_decision.lock().unwrap(),
            Some(PromptDecision::TimedOutDenied)
        );
        assert!(
            !timeout_decision
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .approved()
        );
    }
}
