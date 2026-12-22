// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Canonical domain types shared across all Boreal crates.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Bitmasks for O(1) source filtering in SQLite `apps.source_mask` / `installed_mask`.
pub mod source_bits {
    pub const RPM_FEDORA: i64 = 1 << 0;
    pub const RPM_THIRDPARTY: i64 = 1 << 1;
    pub const FLATPAK_FLATHUB: i64 = 1 << 2;
    pub const FLATPAK_FEDORA_OCI: i64 = 1 << 3;
    pub const FLATPAK_OTHER: i64 = 1 << 4;
    pub const HOMEBREW: i64 = 1 << 5;
    pub const APPIMAGE: i64 = 1 << 6;
    pub const DISTROBOX: i64 = 1 << 7;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    Desktop,
    Console,
    CliCurated,
    CliTool,
    Addon,
    Font,
    Inputmethod,
    ShellExtension,
    Runtime,
    Library,
    MetaGroup,
}

impl AppKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Console => "console",
            Self::CliCurated => "cli_curated",
            Self::CliTool => "cli_tool",
            Self::Addon => "addon",
            Self::Font => "font",
            Self::Inputmethod => "inputmethod",
            Self::ShellExtension => "shell_extension",
            Self::Runtime => "runtime",
            Self::Library => "library",
            Self::MetaGroup => "meta_group",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "desktop" | "desktop-application" => Self::Desktop,
            "console" | "console-application" => Self::Console,
            "cli_curated" => Self::CliCurated,
            "cli_tool" => Self::CliTool,
            "addon" => Self::Addon,
            "font" => Self::Font,
            "inputmethod" | "input-method" => Self::Inputmethod,
            "shell_extension" | "shell-extension" => Self::ShellExtension,
            "runtime" => Self::Runtime,
            "library" => Self::Library,
            "meta_group" => Self::MetaGroup,
            _ => Self::CliTool,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Rpm,
    Flatpak,
    RpmOstree,
    Bootc,
    Homebrew,
    Distrobox,
    AppImage,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rpm => "rpm",
            Self::Flatpak => "flatpak",
            Self::RpmOstree => "rpm_ostree",
            Self::Bootc => "bootc",
            Self::Homebrew => "homebrew",
            Self::Distrobox => "distrobox",
            Self::AppImage => "appimage",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "rpm" => Self::Rpm,
            "flatpak" => Self::Flatpak,
            "rpm_ostree" => Self::RpmOstree,
            "bootc" => Self::Bootc,
            "homebrew" => Self::Homebrew,
            "distrobox" => Self::Distrobox,
            "appimage" => Self::AppImage,
            _ => Self::Rpm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallScope {
    System,
    User,
}

impl InstallScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "user" => Self::User,
            _ => Self::System,
        }
    }
}

/// Reconciled 5-tier Provenance & Build Integrity scale (1 = highest trust, 5 = unverified).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TrustTier {
    /// Fedora Official Koji-signed OR Flathub Verified FOSS open build (incl. open CI uploads like Firefox).
    Tier1OfficialOrVerifiedFoss = 1,
    /// Verified upstream proprietary / external binary (e.g., Flathub Verified proprietary, vendor GPG repo).
    Tier2VerifiedUpstreamBinary = 2,
    /// Community packaged open recipe (unverified Flathub, Homebrew Core, community GPG repo).
    Tier3CommunityPackaged = 3,
    /// Unreviewed personal / third-party repository (COPR, custom `.repo`).
    Tier4UnreviewedThirdParty = 4,
    /// Unsigned / unattested local file sideload.
    Tier5UnverifiedLocal = 5,
}

impl TrustTier {
    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => Self::Tier1OfficialOrVerifiedFoss,
            2 => Self::Tier2VerifiedUpstreamBinary,
            3 => Self::Tier3CommunityPackaged,
            4 => Self::Tier4UnreviewedThirdParty,
            _ => Self::Tier5UnverifiedLocal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tier1OfficialOrVerifiedFoss => "Official / Verified FOSS",
            Self::Tier2VerifiedUpstreamBinary => "Verified Upstream Binary",
            Self::Tier3CommunityPackaged => "Community Packaged",
            Self::Tier4UnreviewedThirdParty => "Unreviewed Third-Party",
            Self::Tier5UnverifiedLocal => "Unverified Local File",
        }
    }
}

/// Strictly monotonic confinement classification (enforces Anti-Paradox Law).
/// Higher rank = strictly stronger confinement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfinementTier {
    Unknown = -1,
    UnsandboxedHost = 0,
    EscapeCapableSandbox = 1,
    ScopedSandboxBroad = 2,
    ScopedSandboxTight = 3,
    StrictSandbox = 4,
}

impl ConfinementTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::StrictSandbox => "Strict Sandbox (Portals Only)",
            Self::ScopedSandboxTight => "Scoped Sandbox",
            Self::ScopedSandboxBroad => "Scoped Sandbox (Broad Access)",
            Self::EscapeCapableSandbox => "Broad Host Access (Sandbox Escape)",
            Self::UnsandboxedHost => "Unsandboxed Host Package",
            Self::Unknown => "Unknown Confinement (No Metadata)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaylandFit {
    WaylandNative,
    WaylandReadyNeedsToggle,
    XWaylandLegacy,
    TerminalOrHeadless,
    Unknown,
}

impl WaylandFit {
    pub fn label(self) -> &'static str {
        match self {
            Self::WaylandNative => "Wayland Native",
            Self::WaylandReadyNeedsToggle => "Wayland Ready (Toggle Available)",
            Self::XWaylandLegacy => "XWayland Legacy",
            Self::TerminalOrHeadless => "CLI / Terminal",
            Self::Unknown => "Display Fit Unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotAsset {
    pub thumb_url: Option<String>,
    pub source_url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub caption: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRecord {
    pub app_id: i64,
    pub canonical_id: String,
    pub app_kind: AppKind,
    pub display_name: String,
    pub name_norm: String,
    pub name_en: String,
    pub summary: String,
    pub summary_en: String,
    pub description_md: Option<String>,
    pub developer_name: Option<String>,
    pub homepage_url: Option<String>,
    pub vcs_url: Option<String>,
    pub bugtracker_url: Option<String>,
    pub license_spdx: Option<String>,
    pub is_foss: bool,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub verify_method: Option<String>,
    pub verify_detail: Option<String>,
    pub source_mask: i64,
    pub installed_mask: i64,
    pub has_update: bool,
    pub has_security_update: bool,
    pub icon_local_path: Option<String>,
    pub icon_remote_url: Option<String>,
    pub accent_color_hex: Option<String>,
    pub screenshots: Vec<ScreenshotAsset>,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub oars_rating_json: Option<String>,
    pub popularity_score: f64,
    pub desktop_id: Option<String>,
    pub aliases: Vec<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageRecord {
    pub package_id: i64,
    pub app_id: i64,
    pub source_kind: SourceKind,
    pub origin: String,
    pub pkg_name: String,
    pub pkg_name_norm: String,
    pub arch: String,
    pub scope: InstallScope,
    pub branch: String,
    pub ref_string: String,
    pub is_installed: bool,
    pub installed_evr: Option<String>,
    pub available_evr: Option<String>,
    pub has_update: bool,
    pub install_reason: String,
    pub download_bytes: i64,
    pub install_bytes: i64,
    pub license_spdx: Option<String>,
    pub summary: String,
    pub homepage_url: Option<String>,
    pub source_rpm: Option<String>,
    pub comps_group: Option<String>,
    pub flatpak_runtime: Option<String>,
    pub flatpak_eol: Option<String>,
    pub build_time: i64,
    pub install_time: i64,
    pub provenance_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinaryRecord {
    pub bin_name: String,
    pub full_path: String,
    pub package_id: i64,
    pub app_id: i64,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionEntry {
    pub perm_category: String,
    pub perm_target: String,
    pub access_mode: String,
    pub risk_tier: String,
    pub is_overridden: bool,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntiFeature {
    pub code: String,
    pub severity: String,
    pub evidence_url: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvisoryRecord {
    pub advisory_id: String,
    pub advisory_type: String,
    pub severity: String,
    pub title: String,
    pub description: String,
    pub issued_at: i64,
    pub cve_ids: Vec<String>,
    pub bz_ids: Vec<String>,
    pub bodhi_url: Option<String>,
    pub packages: Vec<AdvisoryPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvisoryPackage {
    pub pkg_name: String,
    pub arch: String,
    pub fixed_evr: String,
    pub affects_installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustAssessment {
    pub provenance: TrustTier,
    pub provenance_reason: String,
    pub confinement: ConfinementTier,
    pub confinement_holes: Vec<String>,
    pub portals: Vec<String>,
    pub anti_features: Vec<AntiFeature>,
    pub wayland_fit: WaylandFit,
    pub is_foss: bool,
    pub has_root_install_scripts: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchFilters {
    pub verified_only: bool,
    pub strict_sandbox_only: bool,
    pub wayland_only: bool,
    pub foss_only: bool,
    pub zero_anti_features: bool,
    pub installed_only: bool,
    pub cli_only: bool,
    pub include_libraries: bool,
    pub source_origin: Option<String>,
    pub category: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub app_id: i64,
    pub canonical_id: String,
    pub app_kind: AppKind,
    pub display_name: String,
    pub summary: String,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub is_foss: bool,
    pub source_mask: i64,
    pub installed_mask: i64,
    pub has_update: bool,
    pub has_security_update: bool,
    pub icon_local_path: Option<String>,
    pub icon_remote_url: Option<String>,
    pub accent_color_hex: Option<String>,
    pub matched_binary: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMode {
    MutableFedora,
    AtomicRpmOstree,
    AtomicBootc,
    UniversalBlue,
    /// Non-Fedora host: RPM/dnf5, SELinux and Atomic OSTree/bootc features are unsupported.
    Unsupported,
}

impl HostMode {
    /// Whether this host is a Fedora Atomic-family host supporting OS deployments.
    pub fn is_atomic(self) -> bool {
        matches!(
            self,
            Self::AtomicRpmOstree | Self::AtomicBootc | Self::UniversalBlue
        )
    }

    /// Whether this host is a recognised Fedora-family mode (mutable or atomic).
    pub fn is_fedora_family(self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemSnapshotSupport {
    UnsafeSplitBoot {
        root_fstype: String,
        boot_fstype: String,
        reason: String,
    },
    UnsupportedFilesystem {
        root_fstype: String,
    },
    NativeAtomicDeployments,
    VerifiedUnifiedBtrfs {
        snapper_config: String,
        has_grub_btrfs: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostProfile {
    pub mode: HostMode,
    pub os_name: String,
    pub version_id: String,
    pub variant_id: String,
    pub arch: String,
    pub desktop: String,
    pub is_wayland: bool,
    pub has_dnf5daemon: bool,
    pub has_flatpak: bool,
    pub has_fwupd: bool,
    pub has_rpm_ostree: bool,
    pub has_bootc: bool,
    pub has_homebrew: bool,
    pub has_distrobox: bool,
    pub has_toolbox: bool,
    pub has_mise: bool,
    pub has_sysext: bool,
    pub snapshot_support: SystemSnapshotSupport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateLane {
    Lane1Live,
    Lane2OfflineReboot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxState {
    Queued,
    Preflight,
    Resolving,
    AwaitingAuth,
    Downloading,
    Staging,
    Committing,
    PostVerify,
    StagedReboot,
    Committed,
    Paused,
    Canceled,
    Failed,
    InterruptedRecoverable,
}

impl TxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preflight => "preflight",
            Self::Resolving => "resolving",
            Self::AwaitingAuth => "awaiting_auth",
            Self::Downloading => "downloading",
            Self::Staging => "staging",
            Self::Committing => "committing",
            Self::PostVerify => "post_verify",
            Self::StagedReboot => "staged_reboot",
            Self::Committed => "committed",
            Self::Paused => "paused",
            Self::Canceled => "canceled",
            Self::Failed => "failed",
            Self::InterruptedRecoverable => "interrupted_recoverable",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "preflight" => Self::Preflight,
            "resolving" => Self::Resolving,
            "awaiting_auth" => Self::AwaitingAuth,
            "downloading" => Self::Downloading,
            "staging" => Self::Staging,
            "committing" => Self::Committing,
            "post_verify" => Self::PostVerify,
            "staged_reboot" => Self::StagedReboot,
            "committed" => Self::Committed,
            "paused" => Self::Paused,
            "canceled" => Self::Canceled,
            "failed" => Self::Failed,
            "interrupted_recoverable" => Self::InterruptedRecoverable,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxRecord {
    pub tx_id: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub priority: i32,
    pub state: TxState,
    pub phase_cancellable: bool,
    pub backend: String,
    pub operation: String,
    pub scope: InstallScope,
    pub lane: UpdateLane,
    pub targets_json: String,
    pub resolved_plan_json: Option<String>,
    pub pre_snapshot_ref: Option<String>,
    pub progress_pct: f64,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub retry_count: i32,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub boot_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blueprint {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub profile: BlueprintProfile,
    #[serde(default)]
    pub repositories: BTreeMap<String, bool>,
    #[serde(default)]
    pub apps: Vec<BlueprintApp>,
    #[serde(default)]
    pub cli_tools: Vec<BlueprintCliTool>,
    #[serde(default)]
    pub appimages: Vec<BlueprintAppImage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlueprintProfile {
    #[serde(default = "default_auto")]
    pub os_mode: String,
    #[serde(default)]
    pub soak_days_non_security: u32,
    #[serde(default = "default_true")]
    pub apply_security_cves_immediately: bool,
    #[serde(default = "default_true")]
    pub prefer_wayland_native: bool,
}

fn default_auto() -> String {
    "auto".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueprintApp {
    pub id: String,
    pub source: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub verify_tier_min: Option<u8>,
    #[serde(default)]
    pub pin_commit: Option<String>,
    #[serde(default)]
    pub permissions: BlueprintPermissions,
    #[serde(default)]
    pub addons: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlueprintPermissions {
    #[serde(default)]
    pub filesystems: Vec<String>,
    #[serde(default)]
    pub sockets: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueprintCliTool {
    pub name: String,
    #[serde(default)]
    pub atomic_backend: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueprintAppImage {
    pub name: String,
    pub source: String,
    #[serde(default = "default_true")]
    pub verify_sha256: bool,
    #[serde(default)]
    pub update_strategy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliOverlayEntry {
    pub rpm: String,
    #[serde(default)]
    pub homebrew: Option<String>,
    pub name: String,
    #[serde(default)]
    pub binaries: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub summary: String,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub example: Option<String>,
    #[serde(default)]
    pub pop_tier: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeCardDto {
    pub app_id: i64,
    pub canonical_id: String,
    pub app_kind: AppKind,
    pub display_name: String,
    pub summary: String,
    pub icon_local_path: Option<String>,
    pub icon_remote_url: Option<String>,
    pub accent_color_hex: Option<String>,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub is_foss: bool,
    pub primary_source: String,
    pub source_count: usize,
    pub installed: bool,
    #[serde(default)]
    pub categories: Vec<String>,
}

/// Lightweight preview entry inside a [`CategoryShowcase`] tile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryAppPreview {
    pub canonical_id: String,
    pub display_name: String,
    pub icon_local_path: Option<String>,
    pub app_kind: AppKind,
}

/// Counted category bucket paired with top representative apps for visual preview strips.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryShowcase {
    pub id: String,
    pub label: String,
    pub count: i64,
    pub previews: Vec<CategoryAppPreview>,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct BackendCaps: u32 {
        const CATALOG_BROWSE      = 1 << 0;
        const INSTALL_REMOVE      = 1 << 1;
        const LIVE_UPDATES        = 1 << 2;
        const OFFLINE_UPDATES     = 1 << 3;
        const PHASE_CANCEL        = 1 << 4;
        const HISTORY_READ        = 1 << 5;
        const ROLLBACK_DOWNGRADE  = 1 << 6;
        const REPO_MANAGEMENT     = 1 << 7;
        const PERMISSION_SANDBOX  = 1 << 8;
        const LOCAL_FILE_INSTALL  = 1 << 9;
        const SECURITY_ADVISORIES = 1 << 10;
    }
}

/// Normalize a name/identifier into lowercase ASCII-folded search key.
pub fn normalize_search_key(input: &str) -> String {
    input
        .trim()
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Strip `.desktop` suffix for canonical AppStream ID normalization.
pub fn strip_desktop_suffix(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}
