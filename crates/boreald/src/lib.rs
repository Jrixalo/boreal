// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `boreald` session D-Bus daemon, transaction executor, `boreal-helper` client bridge,
//! desktop search providers, and `boreal-sync` catalog pipeline.

pub mod executor;
pub mod helper_client;
pub mod search_providers;
pub mod service;
pub mod sync;

pub use executor::{
    DEFAULT_PROMPT_TIMEOUT, EnqueueRequest, LockDomain, PhaseInterrupted, PlanPreview, PlanSpec,
    PromptDecision, PromptResponse, RealBackendRunner, TxBroadcastEvent, TxExecOutcome,
    TxExecutionContext, TxExecutor, TxRunner, priority, prompt_kind,
};
pub use helper_client::{
    HELPER_JOB_INTERFACE, HELPER1_METHODS, Helper1Proxy, HelperClient, HelperJobProxy,
    HelperJobStatus, HelperUndoPlan,
};
pub use search_providers::{BorealKRunnerProvider, BorealSearchProvider2};
pub use service::{
    AppDetailDto, DaemonConfig, DaemonState, IdleTracker, MigrateFlatpakResult, RecoveryHistoryDto,
    RecoveryInterface, TransactionsInterface, UndoPlanDto, UpdatesInterface, run_daemon,
};
pub use sync::{
    PowerNetworkState, SyncConfig, SyncGuardDecision, SyncStageTimings, SyncSummary,
    evaluate_sync_guard, query_power_network_state, resolve_data_dir, run_sync,
};
