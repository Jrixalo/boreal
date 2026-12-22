// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Boreal Fedora multi-backend engine (`dnf5daemon`, Flatpak, `fwupd`, Atomic `bootc`/`rpm-ostree`,
//! DevTools, AppImage, Two-Lane Update Classifier, Coexistence Manager, and Circuit Breaker).

pub mod appimage;
pub mod atomic;
pub mod circuit;
pub mod coexistence;
pub mod devtools;
pub mod dnf5;
pub mod flatpak;
pub mod fwupd;
pub mod host;
pub mod traits;
pub mod updates;

#[cfg(test)]
mod live_tests;

pub use appimage::LocalAppImageBackend;
pub use atomic::{AtomicBackend, BootcHost, parse_bootc_status_json, validate_oci_registry_ref};
pub use circuit::{
    CircuitBreaker, CircuitConfig, CircuitError, CircuitRegistry, CircuitState, GuardedBackend,
};
pub use coexistence::{
    CoexistenceBackupEntry, CoexistenceBackupStore, CoexistenceManager, CoexistencePaths,
    CoexistenceStatus, InMemoryBackupStore, SystemUpdateTarget,
};
pub use devtools::DevToolsBackend;
pub use dnf5::{
    CompsGroup, Dnf5Backend, DnfSessionGuard, DnfSessionHandle, GpgKeyImportRequest,
    GpgKeyringInfo, LockHolder, NeedsRestartingStatus, OfflineCleanSignature, OfflineStatus,
    OpenSessionOptions, RpmListOptions, SafeDnfConfigKey, StreamedRpmPackage,
};
pub use flatpak::{
    AppDataSnapshot, CrossScopeRuntimeReport, DuplicateRuntimeCost, EffectivePermissions,
    FlatpakBackend, FlatpakCommitEntry, FlatpakPaths, FlatpakPermissionSet, InstalledFlatpakRef,
    MigrationExecOptions, OrphanedAppData, PermissionOverrideDiff, SnapshotStorageMode,
};
pub use fwupd::{FWUPD_BATTERY_LEVEL_INVALID, FwupdBackend};
pub use host::{HostProbe, MountInfoEntry, OsReleaseInfo};
pub use traits::{
    AppImageBackend, AppImageInfo, AppImageIntegrateOptions, AppImagePayloadKind, BackendBase,
    BackendHealth, CatalogBackend, DevEnvironment, DevToolBackend, DevToolRecord, DowngradeRisk,
    FirmwareBackend, FirmwareBatteryGate, FirmwareDevice, FirmwareResult, FirmwareUpdate,
    FuseRuntimeSupport, HistoryEntry, HistoryPackageChange, ManagedAppImage, MigrationOutcome,
    MigrationPhase, MigrationPlan, MigrationStep, OsDeployment, OsDeploymentBackend,
    OsDeploymentStatus, PackageDelta, PlanFailure, RepoDescriptor, ResolvedPlan, SolverRemediation,
    TransactionBackend, TwoLanePlan, TxOperation, TxOutcome, TxProgress, TxPrompt, TxRequest,
    UndoFeasibility, UndoPlan, UpdateItem, as_vercmp,
};
pub use updates::TwoLaneClassifier;
