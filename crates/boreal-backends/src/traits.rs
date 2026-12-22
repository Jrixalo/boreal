// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Core multi-backend traits and canonical structured types for `boreal-backends`.

use anyhow::Result;
use async_trait::async_trait;
use boreal_core::{
    AdvisoryRecord, BackendCaps, InstallScope, PackageRecord, SourceKind, TrustTier, UpdateLane,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Health state of a backend or per-remote circuit breaker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BackendHealth {
    Healthy,
    Degraded {
        reason: String,
    },
    OpenCircuit {
        retry_after_secs: u64,
        last_error: String,
    },
    Unavailable {
        reason: String,
    },
}

impl BackendHealth {
    pub fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy)
    }
}

/// Repository or remote descriptor across RPM, Flatpak, or DevTool origins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDescriptor {
    pub id: String,
    pub name: String,
    pub source_kind: SourceKind,
    pub scope: InstallScope,
    pub enabled: bool,
    pub url: Option<String>,
    pub metalink: Option<String>,
    pub mirrorlist: Option<String>,
    pub gpgcheck: Option<bool>,
    pub gpgkey: Vec<String>,
    pub file_path: Option<PathBuf>,
    pub is_official: bool,
    pub is_oci: bool,
    pub trust_tier: TrustTier,
    pub raw_options: BTreeMap<String, String>,
}

/// Transaction operation kind supported across backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxOperation {
    Install,
    Upgrade,
    Remove,
    Downgrade,
    Reinstall,
    DistroSync,
    OfflineUpgrade,
}

impl TxOperation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Upgrade => "upgrade",
            Self::Remove => "remove",
            Self::Downgrade => "downgrade",
            Self::Reinstall => "reinstall",
            Self::DistroSync => "distro_sync",
            Self::OfflineUpgrade => "offline_upgrade",
        }
    }
}

/// Input specification for planning a transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxRequest {
    pub targets: Vec<String>,
    pub operation: TxOperation,
    pub scope: InstallScope,
    pub allow_erasing: bool,
    pub install_weak_deps: Option<bool>,
    pub clean_requirements_on_remove: Option<bool>,
    pub offline: bool,
    pub download_only: bool,
    pub repo_ids: Vec<String>,
    pub skip_broken: bool,
    pub skip_unavailable: bool,
}

impl TxRequest {
    pub fn install(targets: Vec<String>) -> Self {
        Self {
            targets,
            operation: TxOperation::Install,
            scope: InstallScope::System,
            allow_erasing: false,
            install_weak_deps: None,
            clean_requirements_on_remove: None,
            offline: false,
            download_only: false,
            repo_ids: Vec::new(),
            skip_broken: false,
            skip_unavailable: false,
        }
    }

    pub fn remove(targets: Vec<String>) -> Self {
        Self {
            targets,
            operation: TxOperation::Remove,
            scope: InstallScope::System,
            allow_erasing: false,
            install_weak_deps: None,
            clean_requirements_on_remove: None,
            offline: false,
            download_only: false,
            repo_ids: Vec::new(),
            skip_broken: false,
            skip_unavailable: false,
        }
    }

    pub fn upgrade_all(offline: bool) -> Self {
        Self {
            targets: Vec::new(),
            operation: if offline {
                TxOperation::OfflineUpgrade
            } else {
                TxOperation::Upgrade
            },
            scope: InstallScope::System,
            allow_erasing: false,
            install_weak_deps: None,
            clean_requirements_on_remove: None,
            offline,
            download_only: false,
            repo_ids: Vec::new(),
            skip_broken: false,
            skip_unavailable: false,
        }
    }
}

/// Single package or item delta inside a resolved transaction plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDelta {
    pub object_type: String,
    pub action: String,
    pub name: String,
    pub arch: String,
    pub evr: String,
    pub from_evr: Option<String>,
    pub repo_id: String,
    pub from_repo_id: Option<String>,
    pub download_bytes: u64,
    pub install_bytes: u64,
    pub reason: String,
    pub replaces: Vec<String>,
}

/// Resolved pre-commit transaction plan ready for user diff preview & execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedPlan {
    pub backend_id: String,
    pub operation: TxOperation,
    pub scope: InstallScope,
    pub offline: bool,
    pub download_only: bool,
    pub deltas: Vec<PackageDelta>,
    pub total_download_bytes: u64,
    pub net_install_bytes: i64,
    pub warnings: Vec<String>,
    pub requires_reboot: bool,
    pub raw_result_code: u32,
}

/// Generic, Fedora-Legal-compliant solver remediation classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SolverRemediation {
    /// Dynamic conflict/obsolete swap verified via secondary dry-run (never hardcoded brand names).
    SafePackageSwap {
        incoming: Vec<String>,
        would_remove: Vec<String>,
        dry_run_verified: bool,
        blocked_by_protected: bool,
        summary: String,
    },
    /// Resolution requires erasing additional installed packages with explicit user approval.
    ApproveAllowErasing {
        would_remove: Vec<String>,
        summary: String,
    },
    /// One or more unreachable/broken repositories are blocking unrelated transactions.
    SkipBrokenOrDisableRepo {
        failing_repos: Vec<String>,
        summary: String,
    },
    /// Conflicting filesystem paths across packages.
    FileConflict { paths: Vec<String>, summary: String },
    /// Transaction attempted to remove a protected system or active desktop package.
    ProtectedPackageBlocked {
        packages: Vec<String>,
        summary: String,
    },
    /// GPG key import or cryptographic signature verification is required.
    SignatureOrKeyRequired {
        details: Vec<String>,
        summary: String,
    },
    /// Unclassified solver failure.
    Unclassified { problems: Vec<String> },
}

/// Failure emitted by `TransactionBackend::plan`.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[error("transaction plan failed: {summary}")]
pub struct PlanFailure {
    pub summary: String,
    pub problems: Vec<String>,
    pub structured_problems: Vec<serde_json::Value>,
    pub remediation: Box<SolverRemediation>,
}

/// Live transaction progress event emitted during execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxProgress {
    pub phase: String,
    pub message: String,
    pub cancellable: bool,
    pub progress_pct: f64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub item_name: Option<String>,
}

/// Interactive prompt emitted by a backend during transaction execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxPrompt {
    pub prompt_kind: String,
    pub title: String,
    pub detail: String,
    pub metadata: BTreeMap<String, String>,
}

/// Result of a completed backend transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxOutcome {
    pub backend_id: String,
    pub operation: TxOperation,
    pub staged_for_reboot: bool,
    pub reboot_recommended: bool,
    pub summary: String,
    pub affected_items: usize,
}

/// Package change entry inside a historical transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryPackageChange {
    pub action: String,
    pub name: String,
    pub arch: String,
    pub evr: String,
    pub original_evr: Option<String>,
    pub repo_id: Option<String>,
    pub reason: Option<String>,
}

/// Historical transaction record (e.g. DNF5 history DB).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u64,
    pub start_time: i64,
    pub end_time: i64,
    pub user_id: u32,
    pub description: String,
    pub status: String,
    pub releasever: Option<String>,
    pub comment: Option<String>,
    pub changes: Vec<HistoryPackageChange>,
}

/// Classification of whether a historical DNF5 transaction can be safely undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoFeasibility {
    FeasibleClean,
    FeasibleWithRemovals,
    UnavailablePrunedFromRepo,
    BlockedProtectedPackage,
    Unknown,
}

/// Dry-run undo preview for a historical transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoPlan {
    pub history_id: u64,
    pub feasibility: UndoFeasibility,
    pub summary: String,
    pub would_install: Vec<String>,
    pub would_remove: Vec<String>,
    pub unavailable_packages: Vec<String>,
    pub blocked_protected: Vec<String>,
    pub recommended_flags: Vec<String>,
}

/// Unified pending update candidate fed into `TwoLaneClassifier`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateItem {
    pub canonical_id: String,
    pub pkg_name: String,
    pub arch: String,
    pub source_kind: SourceKind,
    pub origin: String,
    pub scope: InstallScope,
    pub installed_evr: Option<String>,
    pub available_evr: String,
    pub download_bytes: u64,
    pub install_bytes: u64,
    pub is_security: bool,
    pub advisory_ids: Vec<String>,
    pub requires_reboot_hint: bool,
    pub provides_shared_libs: bool,
    pub summary: String,
    #[serde(default)]
    pub categories: Vec<String>,
}

/// Reconciled Two-Lane Update classification plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoLanePlan {
    pub lane1_live: Vec<UpdateItem>,
    pub lane2_offline_reboot: Vec<UpdateItem>,
    /// Lane assigned atomically to the entire pending RPM batch (never split!).
    pub rpm_lane: Option<UpdateLane>,
    /// Packages and reasons that forced the RPM batch into Lane 2.
    pub rpm_reboot_reasons: Vec<String>,
    /// True if `dnf5` already has a pending offline transaction on disk.
    pub staged_offline_pending: bool,
    /// Non-empty warning if executing a live RPM operation would invalidate a staged offline tx.
    pub invalidation_warning: Option<String>,
    /// True if a UEFI/reboot firmware capsule is included in Lane 2.
    pub has_uefi_capsule: bool,
    /// True when UEFI capsule updates warrant a TPM2 / LUKS recovery key warning.
    pub tpm2_luks_advisory: bool,
}

/// Hardware firmware device discovered via `org.freedesktop.fwupd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareDevice {
    pub device_id: String,
    pub name: String,
    pub vendor: String,
    pub summary: String,
    pub version: String,
    pub version_lowest: Option<String>,
    pub protocol: Option<String>,
    pub plugin: Option<String>,
    pub flags: u64,
    pub update_state: u32,
    pub updatable: bool,
    pub is_internal: bool,
    pub needs_reboot: bool,
    pub needs_bootloader: bool,
    pub only_offline: bool,
    pub icon: Vec<String>,
}

/// Available firmware release for a `FirmwareDevice`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareUpdate {
    pub device_id: String,
    pub device_name: String,
    pub version: String,
    pub summary: String,
    pub description: String,
    pub urgency: u32,
    pub size_bytes: u64,
    pub checksums: Vec<String>,
    pub locations: Vec<String>,
    pub needs_reboot: bool,
    pub is_uefi_capsule: bool,
}

/// Battery, AC power, and TPM2/LUKS safety gate for firmware updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareBatteryGate {
    /// Raw fwupd `BatteryLevel` property (`101` = desktop/AC-only invalid sentinel).
    pub battery_level: u32,
    /// Raw fwupd `BatteryThreshold` property.
    pub battery_threshold: u32,
    /// True when `battery_level == 101` (desktop / AC-only host without battery).
    pub is_desktop_ac_sentinel: bool,
    /// Best-effort UPower `OnBattery` state (`None` if UPower unavailable).
    pub on_battery: Option<bool>,
    /// True when safe to flash firmware (desktop sentinel OR level >= threshold and not on battery).
    pub allowed: bool,
    pub block_reason: Option<String>,
    /// True if TPM2 device + LUKS encrypted volumes are detected on host.
    pub tpm2_luks_detected: bool,
    /// Plain-English TPM2 / LUKS pre-UEFI-capsule advisory when relevant.
    pub tpm2_luks_advisory: Option<String>,
}

/// Post-boot firmware update result from `fwupd::GetResults` / `GetHistory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareResult {
    pub device_id: String,
    pub device_name: String,
    pub update_state: u32,
    pub update_error: Option<String>,
    pub version: Option<String>,
    pub modified: u64,
}

/// Individual phase in the 6-phase Zero-Data-Loss Flatpak source migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationPhase {
    Preflight,
    VerifiedSnapshot,
    PrePullTarget,
    AtomicCutoverAndOverrideSanitize,
    PostVerify,
    RetainRevertWindow7Days,
}

/// Status of a single migration step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationStep {
    pub phase: MigrationPhase,
    pub description: String,
    pub completed: bool,
    pub detail: Option<String>,
}

/// Version downgrade risk assessment during cross-remote migration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DowngradeRisk {
    pub installed_version: String,
    pub target_version: String,
    pub warning: String,
}

/// Complete 6-phase migration plan between Flatpak remotes (e.g. Fedora OCI -> Flathub).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationPlan {
    pub tx_id: String,
    pub from_app_id: String,
    pub from_remote: String,
    pub to_app_id: String,
    pub to_remote: String,
    pub scope: InstallScope,
    pub id_mismatch: bool,
    pub case_only_mismatch: bool,
    pub app_is_running: bool,
    pub downgrade_risk: Option<DowngradeRisk>,
    pub required_free_bytes: u64,
    pub available_free_bytes: u64,
    pub has_sufficient_space: bool,
    pub source_data_bytes: u64,
    pub stripped_override_keys: Vec<String>,
    pub rewritten_override_refs: Vec<String>,
    pub sanitized_override_ini: Option<String>,
    pub snapshot_dir: PathBuf,
    pub revert_retain_until: i64,
    pub steps: Vec<MigrationStep>,
}

/// Outcome of executing a `MigrationPlan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationOutcome {
    pub tx_id: String,
    pub succeeded: bool,
    pub rolled_back: bool,
    pub dry_run: bool,
    pub snapshot_dir: PathBuf,
    pub revert_retain_until: i64,
    pub steps: Vec<MigrationStep>,
    pub summary: String,
}

/// Atomic OS deployment entry (`bootc` or `rpm-ostree`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsDeployment {
    pub id: String,
    pub image_ref: Option<String>,
    pub image_digest: Option<String>,
    pub version: Option<String>,
    pub timestamp: Option<String>,
    pub booted: bool,
    pub staged: bool,
    pub rollback: bool,
    pub pinned: bool,
    pub incompatible: bool,
    pub origin: Option<String>,
    pub layered_packages: Vec<String>,
}

/// Atomic OS deployment status summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsDeploymentStatus {
    pub backend: String,
    pub booted: Option<OsDeployment>,
    pub staged: Option<OsDeployment>,
    pub rollback: Option<OsDeployment>,
    pub deployments: Vec<OsDeployment>,
    pub transaction_in_progress: bool,
}

/// Developer environment discovered on host (Homebrew, Distrobox, Toolbx, mise, sysext).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevEnvironment {
    pub kind: String,
    pub name: String,
    pub id: Option<String>,
    pub status: String,
    pub image_or_path: String,
    pub available: bool,
}

/// Installed CLI / developer tool managed by a `DevToolBackend`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevToolRecord {
    pub provider: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub path: Option<PathBuf>,
}

/// FUSE runtime capabilities detected on the host for AppImages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuseRuntimeSupport {
    pub has_fuse2: bool,
    pub has_fuse3: bool,
    pub has_fusermount: bool,
    pub has_fusermount3: bool,
}

/// Payload format embedded inside an AppImage binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppImagePayloadKind {
    Type2SquashFs,
    Type2DwarFs,
    Type1Iso9660,
    Unknown,
}

/// Inspection summary for a candidate `.AppImage` file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppImageInfo {
    pub source_path: PathBuf,
    pub file_size: u64,
    pub sha256_hex: String,
    pub is_elf: bool,
    pub elf_bits: u8,
    pub appimage_type: u8,
    pub payload_kind: AppImagePayloadKind,
    pub payload_offset: u64,
    pub fuse_support: FuseRuntimeSupport,
    pub requires_extraction: bool,
    pub estimated_unpacked_bytes: u64,
}

/// Managed AppImage integrated into `$XDG_DATA_HOME/boreal/appimages/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedAppImage {
    pub id: String,
    pub name: String,
    pub binary_path: PathBuf,
    pub extracted_dir: Option<PathBuf>,
    pub desktop_file_path: PathBuf,
    pub icon_path: Option<PathBuf>,
    pub sha256_hex: String,
    pub payload_kind: AppImagePayloadKind,
    pub installed_at: i64,
    pub disk_bytes: u64,
}

/// Options when integrating an AppImage.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppImageIntegrateOptions {
    pub display_name: Option<String>,
    pub force_extract: bool,
    pub expected_sha256: Option<String>,
    pub desktop_exec_args: Vec<String>,
}

/// Base trait implemented by every Boreal backend.
pub trait BackendBase: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn capabilities(&self) -> BackendCaps;
    fn health(&self) -> BackendHealth;
}

/// Read-only catalog, installed inventory, update, and advisory provider.
#[async_trait]
pub trait CatalogBackend: BackendBase {
    async fn list_repos(&self) -> Result<Vec<RepoDescriptor>>;
    async fn list_installed(&self) -> Result<Vec<PackageRecord>>;
    async fn list_updates(&self) -> Result<Vec<UpdateItem>>;
    async fn list_advisories(&self) -> Result<Vec<AdvisoryRecord>>;
}

/// Transactional planning, execution, history, and undo provider.
#[async_trait]
pub trait TransactionBackend: BackendBase {
    async fn plan(&self, req: &TxRequest) -> std::result::Result<ResolvedPlan, PlanFailure>;
    async fn execute(
        &self,
        plan: &ResolvedPlan,
        progress_tx: mpsc::Sender<TxProgress>,
        prompt_tx: mpsc::Sender<TxPrompt>,
        cancel: CancellationToken,
    ) -> Result<TxOutcome>;
    async fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>>;
    async fn plan_undo(&self, history_id: u64) -> Result<UndoPlan>;
}

/// Atomic OS deployment provider (`bootc` / `rpm-ostree`).
#[async_trait]
pub trait OsDeploymentBackend: BackendBase {
    async fn status(&self) -> Result<OsDeploymentStatus>;
    async fn check_upgrade(&self) -> Result<Option<String>>;
    async fn stage_upgrade(&self, download_only: bool) -> Result<String>;
    async fn switch_image(&self, oci_image_ref: &str) -> Result<String>;
    async fn pin_deployment(&self, deployment_id: &str, pinned: bool) -> Result<()>;
    async fn rollback(&self) -> Result<String>;
}

/// Hardware firmware provider (`org.freedesktop.fwupd`).
#[async_trait]
pub trait FirmwareBackend: BackendBase {
    async fn list_devices(&self) -> Result<Vec<FirmwareDevice>>;
    async fn list_updates(&self) -> Result<Vec<FirmwareUpdate>>;
    async fn battery_gate(&self) -> Result<FirmwareBatteryGate>;
    async fn install_update(&self, device_id: &str, cab_path: &Path) -> Result<()>;
    async fn last_boot_results(&self) -> Result<Vec<FirmwareResult>>;
}

/// Developer / CLI environment provider (Homebrew, Distrobox, Toolbx, mise, sysext).
#[async_trait]
pub trait DevToolBackend: BackendBase {
    async fn list_environments(&self) -> Result<Vec<DevEnvironment>>;
    async fn list_installed_tools(&self) -> Result<Vec<DevToolRecord>>;
    async fn install_tool(&self, provider: &str, name: &str) -> Result<String>;
    async fn remove_tool(&self, provider: &str, name: &str) -> Result<String>;
    async fn export_desktop_app(
        &self,
        container: &str,
        app_name: &str,
        enable: bool,
    ) -> Result<String>;
}

/// Managed AppImage inspection & integration provider.
#[async_trait]
pub trait AppImageBackend: BackendBase {
    async fn inspect_file(&self, path: &Path) -> Result<AppImageInfo>;
    async fn integrate(
        &self,
        path: &Path,
        opts: &AppImageIntegrateOptions,
    ) -> Result<ManagedAppImage>;
    async fn list_managed(&self) -> Result<Vec<ManagedAppImage>>;
    async fn uninstall(&self, id: &str, delete_data: bool) -> Result<bool>;
}

/// AppStream / RPM-compatible version comparator (`as_vercmp` / `rpmvercmp`).
///
/// Correctly handles non-SemVer versions common in Fedora and Flathub such as
/// `0.4.32-3`, `2026.11.16-3`, `1.2.95.453.g0eeebbed`, `1:1.0.10-f1`, and `~rc1` / `^post1`.
pub fn as_vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }

    // Handle optional epoch: prefix (e.g. "1:2.0" vs "0:3.0")
    let (epoch_a, rest_a) = split_epoch(a);
    let (epoch_b, rest_b) = split_epoch(b);
    match epoch_a.cmp(&epoch_b) {
        Ordering::Equal => {}
        ord => return ord,
    }

    // Split optional `-release` suffix
    let (ver_a, rel_a) = split_release(rest_a);
    let (ver_b, rel_b) = split_release(rest_b);

    match rpm_segment_cmp(ver_a, ver_b) {
        Ordering::Equal => match (rel_a, rel_b) {
            (Some(ra), Some(rb)) => rpm_segment_cmp(ra, rb),
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        },
        ord => ord,
    }
}

fn split_epoch(s: &str) -> (u64, &str) {
    if let Some((ep, rest)) = s.split_once(':')
        && !ep.is_empty()
        && ep.bytes().all(|b| b.is_ascii_digit())
    {
        return (ep.parse::<u64>().unwrap_or(0), rest);
    }
    (0, s)
}

fn split_release(s: &str) -> (&str, Option<&str>) {
    if let Some((v, r)) = s.split_once('-') {
        (v, Some(r))
    } else {
        (s, None)
    }
}

fn rpm_segment_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut ia = 0;
    let mut ib = 0;

    while ia < ab.len() || ib < bb.len() {
        // Skip non-alphanumeric separators except '~' and '^'
        while ia < ab.len() && !ab[ia].is_ascii_alphanumeric() && ab[ia] != b'~' && ab[ia] != b'^' {
            ia += 1;
        }
        while ib < bb.len() && !bb[ib].is_ascii_alphanumeric() && bb[ib] != b'~' && bb[ib] != b'^' {
            ib += 1;
        }

        // Tilde sorts earlier than everything, including end-of-string
        let a_tilde = ia < ab.len() && ab[ia] == b'~';
        let b_tilde = ib < bb.len() && bb[ib] == b'~';
        if a_tilde || b_tilde {
            if !a_tilde {
                return Ordering::Greater;
            }
            if !b_tilde {
                return Ordering::Less;
            }
            ia += 1;
            ib += 1;
            continue;
        }

        // Caret sorts later than end-of-string, earlier than anything else
        let a_caret = ia < ab.len() && ab[ia] == b'^';
        let b_caret = ib < bb.len() && bb[ib] == b'^';
        if a_caret || b_caret {
            if ia >= ab.len() {
                return Ordering::Less;
            }
            if ib >= bb.len() {
                return Ordering::Greater;
            }
            if !a_caret {
                return Ordering::Greater;
            }
            if !b_caret {
                return Ordering::Less;
            }
            ia += 1;
            ib += 1;
            continue;
        }

        if ia >= ab.len() || ib >= bb.len() {
            break;
        }

        let is_num = ab[ia].is_ascii_digit();
        let a_start = ia;
        let b_start = ib;

        if is_num {
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
        } else {
            while ia < ab.len() && ab[ia].is_ascii_alphabetic() {
                ia += 1;
            }
            while ib < bb.len() && bb[ib].is_ascii_alphabetic() {
                ib += 1;
            }
        }

        // Numeric segment always beats alphabetic segment
        if b_start == ib {
            return if is_num {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        if is_num {
            let mut sa = &ab[a_start..ia];
            let mut sb = &bb[b_start..ib];
            while sa.len() > 1 && sa[0] == b'0' {
                sa = &sa[1..];
            }
            while sb.len() > 1 && sb[0] == b'0' {
                sb = &sb[1..];
            }
            match sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb)) {
                Ordering::Equal => {}
                ord => return ord,
            }
        } else {
            match ab[a_start..ia].cmp(&bb[b_start..ib]) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
    }

    if ia >= ab.len() && ib >= bb.len() {
        Ordering::Equal
    } else if ia < ab.len() {
        Ordering::Greater
    } else {
        Ordering::Less
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vercmp_handles_rpm_and_flatpak_versions() {
        assert_eq!(as_vercmp("1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(as_vercmp("0.4.32-3", "0.4.32-2"), Ordering::Greater);
        assert_eq!(as_vercmp("2026.11.16-3", "2026.2.1-1"), Ordering::Greater);
        assert_eq!(as_vercmp("1:1.0.0", "2.0.0"), Ordering::Greater);
        assert_eq!(as_vercmp("1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(as_vercmp("1.0^20260101", "1.0"), Ordering::Greater);
        assert_eq!(
            as_vercmp("1.2.95.453.g0eeebbed", "1.2.95.452.g0eeebbed"),
            Ordering::Greater
        );
    }
}
