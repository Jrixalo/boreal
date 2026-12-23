// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete `clap` CLI command taxonomy and scriptable exit codes for `/usr/bin/boreal`.

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::process::ExitCode;

/// Scriptable process exit codes emitted by `boreal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BorealExitCode {
    /// Operation completed cleanly.
    Success = 0,
    /// Runtime or backend error.
    Error = 1,
    /// Invalid CLI usage or arguments.
    Usage = 2,
    /// Pending updates detected (`boreal update --check`).
    UpdatesAvailable = 10,
    /// System reboot required (`needs-restarting` or staged offline update).
    RebootRequired = 11,
    /// Workstation drift detected (`boreal blueprint diff`).
    BlueprintDrift = 12,
    /// Action blocked by trust, GPG, SHA-256, or protected-package policy.
    TrustPolicyBlocked = 13,
}

impl BorealExitCode {
    pub const fn code(self) -> u8 {
        self as u8
    }
}

impl From<BorealExitCode> for ExitCode {
    fn from(value: BorealExitCode) -> Self {
        ExitCode::from(value.code())
    }
}

/// Boreal — Fedora-native multi-source software store, CLI & terminal UI.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "boreal",
    version,
    about = "Fedora-native multi-source software store, CLI, and interactive TUI",
    long_about = None
)]
pub struct Cli {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true, conflicts_with = "yaml")]
    pub json: bool,

    /// Emit machine-readable YAML output.
    #[arg(long, global = true, conflicts_with = "json")]
    pub yaml: bool,

    /// Disable ANSI color output (also honors NO_COLOR).
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Suppress informational output and progress logs.
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Automatically answer yes to confirmation prompts.
    #[arg(short, long, global = true)]
    pub yes: bool,

    /// Preview planned changes without mutating packages, files, or state.
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Override Boreal storage root (cache/state/data/config isolation).
    #[arg(long, global = true, value_name = "PATH")]
    pub root: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Sub-10ms hybrid search across RPMs, Flatpaks, CLI tools, and binaries.
    Search(SearchArgs),
    /// Show full application details, 4-pillar trust strip, sources, and binaries.
    Info(InfoArgs),
    /// Compare all available origins side-by-side (Origin, Version, Trust, Sandbox, Sizes).
    Sources(SourcesArgs),
    /// Show full 4-Pillar Trust & Fit report (Provenance, Capabilities, Anti-Features, Wayland).
    Trust(TrustArgs),
    /// Install an application or CLI tool (with Atomic guidance & dry-run diff preview).
    Install(InstallArgs),
    /// Remove an installed application (with optional snapshot or Flatpak data zap).
    Remove(RemoveArgs),
    /// Execute 6-phase zero-data-loss Flatpak source migration (e.g. Fedora OCI -> Flathub).
    Migrate(MigrateArgs),
    /// Inspect or integrate a local .rpm, .flatpak*, or .AppImage package file.
    Sideload(SideloadArgs),
    /// Check, preview, or apply Two-Lane updates (Live vs. Offline Reboot).
    Update(UpdateArgs),
    /// Pin an app or package version in durable state.
    Pin(PinArgs),
    /// Remove a version pin, skip rule, or soak policy for an app.
    Unpin(UnpinArgs),
    /// Skip a specific version update for an app.
    Skip(SkipArgs),
    /// Configure a non-security update soak window (in days) for an app.
    Soak(SoakArgs),
    /// Inspect or modify Flatpak sandbox permissions (Flatseal parity).
    Perms(PermsArgs),
    /// Create, list, or restore Flatpak app-data snapshots (Warehouse CoW/zstd parity).
    Snapshot(SnapshotArgs),
    /// Inspect commit history or roll back a Flatpak app or Atomic OS deployment.
    Rollback(RollbackArgs),
    /// Audit disk usage across orphaned ~/.var/app data, duplicate runtimes, and caches.
    Storage(StorageArgs),
    /// Clean unused Flatpak runtimes, orphaned app data, or Boreal caches.
    Clean(CleanArgs),
    /// Show unified DNF5 + Boreal transaction history timeline.
    History(HistoryArgs),
    /// Plan or execute an undo of a historical DNF5 transaction.
    Undo(UndoArgs),
    /// Export, diff, or apply declarative workstation blueprints (YAML).
    Blueprint(BlueprintArgs),
    /// Run comprehensive live Fedora health diagnostics.
    Doctor,
    /// Show concise store & update status (supports Waybar JSON).
    Status(StatusArgs),
    /// Inspect or toggle reversible GNOME Software / KDE Discover coexistence.
    Coexistence(CoexistenceArgs),
    /// Sync AppStream, Flatpak, RPM, and CLI overlay metadata into the local catalog.
    Sync(SyncArgs),
    /// Show bundled legal documents (overview, privacy, terms, disclaimer, trademarks, licence, security).
    Legal(LegalArgs),
    /// Print the GNU General Public License v3.0 or later text bundled with Boreal.
    License,
    /// Explore bundled third-party dependency licences offline (search, filter, --json).
    Licenses(LicensesArgs),
    /// Show the Privacy Policy or live local privacy status (`boreal privacy status`).
    Privacy(PrivacyArgs),
    /// Manage GitHub repository sources configured for Boreal's store.
    Github(GithubArgs),
    /// Launch the interactive Ratatui terminal UI.
    Tui(TuiArgs),
}

#[derive(Debug, Clone, Args)]
pub struct GithubArgs {
    #[command(subcommand)]
    pub action: GithubAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum GithubAction {
    /// Add a GitHub repository source by `owner/repo`, `github.com/owner/repo`, or GitHub URL.
    Add {
        /// GitHub repository (`owner/repo` or `https://github.com/owner/repo`).
        repo: String,
    },
    /// List configured GitHub repository sources.
    List,
    /// Remove a configured GitHub repository source.
    Remove {
        /// GitHub repository (`owner/repo` or GitHub URL).
        repo: String,
    },
    /// Enable a configured GitHub repository source.
    Enable {
        /// GitHub repository (`owner/repo` or GitHub URL).
        repo: String,
    },
    /// Disable a configured GitHub repository source.
    Disable {
        /// GitHub repository (`owner/repo` or GitHub URL).
        repo: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct LegalArgs {
    /// Topic to display: privacy, terms, disclaimer, trademarks, license, security,
    /// overview (default when omitted).
    pub topic: Option<String>,

    /// List available legal document topics instead of printing a document.
    #[arg(long)]
    pub list: bool,
}

#[derive(Debug, Clone, Args)]
pub struct LicensesArgs {
    /// Search package name, version, SPDX expression, copyright notices or notes.
    #[arg(long, short = 's')]
    pub search: Option<String>,

    /// Filter by exact SPDX licence expression (e.g. `MPL-2.0`).
    #[arg(long)]
    pub license: Option<String>,

    /// Filter by dependency kind: direct, transitive, or system.
    #[arg(long)]
    pub kind: Option<String>,

    /// Show full details and bundled licence text for a package name.
    #[arg(long)]
    pub show: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct PrivacyArgs {
    #[command(subcommand)]
    pub action: Option<PrivacyAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum PrivacyAction {
    /// Show live privacy status, local data locations and storage usage.
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SearchOutputFormat {
    Table,
    Json,
    Rofi,
    Fuzzel,
    Wofi,
}

#[derive(Debug, Clone, Args)]
pub struct SearchArgs {
    /// Query terms and optional operators (bin:, rpm:, flatpak:, installed:, verified:, cat:, cve:).
    #[arg(value_name = "QUERY")]
    pub query: Vec<String>,

    /// Restrict results to verified publishers/official builds.
    #[arg(long)]
    pub verified: bool,

    /// Restrict results to strictly sandboxed Flatpak apps.
    #[arg(long)]
    pub strict_sandbox: bool,

    /// Restrict results to Wayland-native applications.
    #[arg(long)]
    pub wayland: bool,

    /// Restrict results to OSI/FSF Free & Open Source Software.
    #[arg(long)]
    pub foss: bool,

    /// Exclude apps with detected anti-features.
    #[arg(long)]
    pub zero_af: bool,

    /// Restrict results to installed apps only.
    #[arg(long)]
    pub installed: bool,

    /// Restrict results to CLI and console tools.
    #[arg(long)]
    pub cli_only: bool,

    /// Include low-level libraries and runtimes in results.
    #[arg(long)]
    pub include_libraries: bool,

    /// Filter by source: raw package origins (e.g. fedora, updates, extra,
    /// cli-overlay, flathub) or SOURCES labels (flathub, fedora-oci, flatpak,
    /// fedora-rpm, 3p-rpm, brew, distrobox, appimage), or `rpm` for all RPM-backed apps.
    #[arg(long)]
    pub source: Option<String>,

    /// Filter by category (e.g. Development, AudioVideo, Utility).
    #[arg(long)]
    pub category: Option<String>,

    /// Maximum number of results to display.
    #[arg(long, default_value_t = 30)]
    pub limit: usize,

    /// Output format (table, json, rofi, fuzzel, wofi).
    #[arg(long, value_enum, default_value_t = SearchOutputFormat::Table)]
    pub format: SearchOutputFormat,
}

#[derive(Debug, Clone, Args)]
pub struct InfoArgs {
    /// Canonical app ID, package name, or CLI binary name (e.g. org.mozilla.firefox, rg).
    pub id: String,
}

#[derive(Debug, Clone, Args)]
pub struct SourcesArgs {
    /// Canonical app ID, package name, or CLI binary name.
    pub id: String,
}

#[derive(Debug, Clone, Args)]
pub struct TrustArgs {
    /// Canonical app ID, package name, or CLI binary name.
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScopeArg {
    System,
    User,
}

impl From<ScopeArg> for boreal_core::InstallScope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::System => boreal_core::InstallScope::System,
            ScopeArg::User => boreal_core::InstallScope::User,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct InstallArgs {
    /// Canonical app ID, package name, or binary name to install (use `boreal sideload`
    /// for local .rpm/.flatpak/.AppImage package files).
    pub id: String,

    /// Preferred source origin (e.g. flathub, fedora, rpm, homebrew).
    #[arg(long)]
    pub source: Option<String>,

    /// Installation scope for Flatpak targets (system or user).
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Preview resolved transaction diff without applying changes.
    #[arg(long)]
    pub diff: bool,

    /// Allow replacing/erasing conflicting packages during RPM resolution.
    #[arg(long)]
    pub allow_replace: bool,

    /// Disable weak/recommended RPM dependencies (`install_weak_deps=False`).
    #[arg(long)]
    pub no_recommends: bool,

    /// Explicitly opt into rpm-ostree/bootc host RPM layering on Atomic systems.
    #[arg(long)]
    pub atomic_layer: bool,

    /// Block installation (exit 13) if trust tier is weaker than this threshold (1=strictest..5).
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=5))]
    pub min_trust: Option<u8>,
}

#[derive(Debug, Clone, Args)]
pub struct RemoveArgs {
    /// Canonical app ID or package name to remove.
    pub id: String,

    /// Restrict removal to a specific source origin.
    #[arg(long)]
    pub source: Option<String>,

    /// Scope for Flatpak removal (system or user).
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Also purge Flatpak user app data under ~/.var/app/<id>.
    #[arg(long)]
    pub zap: bool,

    /// Take a Warehouse CoW/tar.zst data snapshot before removing a Flatpak app.
    #[arg(long)]
    pub snapshot_first: bool,
}

#[derive(Debug, Clone, Args)]
pub struct MigrateArgs {
    /// Installed Flatpak app ID (e.g. org.mozilla.Firefox or org.mozilla.firefox).
    pub id: String,

    /// Target Flatpak remote (e.g. flathub).
    #[arg(long)]
    pub to: String,

    /// Source Flatpak remote (auto-detected from installed ref if omitted).
    #[arg(long)]
    pub from: Option<String>,

    /// Explicit target Flatpak app ID if it differs from the source ID.
    #[arg(long)]
    pub to_id: Option<String>,

    /// Installation scope (system or user; auto-detected if omitted).
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Acknowledge version downgrade schema risk when target version is older.
    #[arg(long)]
    pub ack_downgrade: bool,

    /// Allow migration even if an active sandbox instance is detected.
    #[arg(long)]
    pub allow_running: bool,
}

#[derive(Debug, Clone, Args)]
pub struct SideloadArgs {
    /// Path to a local .rpm, .flatpak, .flatpakref, .flatpakrepo, or .AppImage file.
    pub file: PathBuf,

    /// Integrate a verified AppImage into $XDG_DATA_HOME/boreal/appimages/ (AppImage only;
    /// rejected with a clear error for RPMs).
    #[arg(long)]
    pub integrate: bool,

    /// Expected SHA-256 hex digest (exits 13 on mismatch).
    #[arg(long)]
    pub sha256: Option<String>,

    /// Force SquashFS/DwarFS extraction when integrating an AppImage.
    #[arg(long)]
    pub force_extract: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum UpdateLaneArg {
    Instant,
    System,
    All,
}

#[derive(Debug, Clone, Args)]
pub struct UpdateArgs {
    /// Update lane selection: instant (Lane 1 live), system (Lane 2 reboot), or all.
    #[arg(long, value_enum, default_value_t = UpdateLaneArg::All)]
    pub lane: UpdateLaneArg,

    /// Check for pending updates and exit 10 if updates exist (or 11 if reboot required).
    #[arg(long)]
    pub check: bool,

    /// Restrict to security / CVE updates only.
    #[arg(long)]
    pub cve_only: bool,

    /// Show detailed resolved update diff without applying changes.
    #[arg(long)]
    pub diff: bool,
}

#[derive(Debug, Clone, Args)]
pub struct PinArgs {
    /// App canonical ID or package name to pin.
    pub id: String,

    /// Optional version or commit string to pin (defaults to current installed version).
    #[arg(id = "target_version", value_name = "VERSION")]
    pub version: Option<String>,

    /// Optional human-readable reason for pinning.
    #[arg(long, default_value = "")]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PinKindArg {
    Pin,
    Skip,
    Soak,
    All,
}

#[derive(Debug, Clone, Args)]
pub struct UnpinArgs {
    /// App canonical ID or package name to unpin.
    pub id: String,

    /// Preference kind to remove (default: all).
    #[arg(long, value_enum, default_value_t = PinKindArg::All)]
    pub kind: PinKindArg,
}

#[derive(Debug, Clone, Args)]
pub struct SkipArgs {
    /// App canonical ID or package name.
    pub id: String,

    /// Specific version to skip during updates.
    #[arg(id = "target_version", value_name = "VERSION")]
    pub version: String,

    /// Optional reason for skipping this version.
    #[arg(long, default_value = "")]
    pub reason: String,
}

#[derive(Debug, Clone, Args)]
pub struct SoakArgs {
    /// App canonical ID or package name.
    pub id: String,

    /// Number of soak days to wait before applying non-security updates.
    pub days: u32,

    /// Optional reason for soak policy.
    #[arg(long, default_value = "")]
    pub reason: String,
}

#[derive(Debug, Clone, Args)]
pub struct PermsArgs {
    #[command(subcommand)]
    pub action: PermsAction,
}

#[derive(Debug, Clone, Args)]
pub struct PermsSetArgs {
    /// Installed Flatpak app ID.
    pub id: String,
    /// Grant filesystem access (e.g. xdg-download, ~/Projects:ro).
    #[arg(long = "filesystem")]
    pub filesystem: Vec<String>,
    /// Revoke filesystem access (e.g. home, host).
    #[arg(long = "no-filesystem")]
    pub no_filesystem: Vec<String>,
    /// Grant socket access (e.g. wayland, pulseaudio).
    #[arg(long = "socket")]
    pub socket: Vec<String>,
    /// Revoke socket access (e.g. x11, fallback-x11).
    #[arg(long = "no-socket")]
    pub no_socket: Vec<String>,
    /// Grant device access (e.g. dri, all).
    #[arg(long = "device")]
    pub device: Vec<String>,
    /// Revoke device access.
    #[arg(long = "no-device")]
    pub no_device: Vec<String>,
    /// Grant shared namespace (e.g. network, ipc).
    #[arg(long = "share")]
    pub share: Vec<String>,
    /// Revoke shared namespace (e.g. network).
    #[arg(long = "no-share")]
    pub no_share: Vec<String>,
    /// Set environment variable (KEY=VALUE).
    #[arg(long = "env")]
    pub env: Vec<String>,
    /// Remove environment variable override (KEY).
    #[arg(long = "unset-env")]
    pub unset_env: Vec<String>,
    /// Grant session D-Bus talk permission.
    #[arg(long = "talk-name")]
    pub talk_name: Vec<String>,
    /// Grant session D-Bus own permission.
    #[arg(long = "own-name")]
    pub own_name: Vec<String>,
    /// Revoke session D-Bus name permission.
    #[arg(long = "no-talk-name")]
    pub no_talk_name: Vec<String>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum PermsAction {
    /// Show effective permissions (Portals vs Static Holes + Overrides).
    List {
        /// Installed Flatpak app ID.
        id: String,
    },
    /// Atomically add or revoke user-scoped Flatpak permission overrides.
    Set(Box<PermsSetArgs>),
    /// Delete all user overrides for a Flatpak app and restore defaults.
    Reset {
        /// Installed Flatpak app ID.
        id: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct SnapshotArgs {
    #[command(subcommand)]
    pub action: SnapshotAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum SnapshotAction {
    /// Snapshot ~/.var/app/<id> and overrides using Btrfs FICLONE reflink or tar.zst.
    Create {
        /// Flatpak app ID.
        id: String,
        /// Optional descriptive note stored in the snapshot manifest.
        #[arg(long)]
        note: Option<String>,
    },
    /// List stored Flatpak app-data snapshots.
    List {
        /// Optional Flatpak app ID filter.
        id: Option<String>,
    },
    /// Atomically restore a snapshot back into ~/.var/app/<id>.
    Restore {
        /// Flatpak app ID.
        id: String,
        /// Snapshot ID from `boreal snapshot list`.
        snapshot_id: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct RollbackArgs {
    /// Flatpak app ID to inspect or roll back (omit when using --os).
    pub id: Option<String>,

    /// Specific Flatpak OSTree commit hash to deploy.
    #[arg(long)]
    pub commit: Option<String>,

    /// Inspect or roll back Atomic OS deployments (bootc / rpm-ostree).
    #[arg(long)]
    pub os: bool,

    /// Explicit Flatpak remote (auto-detected if omitted).
    #[arg(long)]
    pub remote: Option<String>,

    /// Flatpak installation scope (system or user).
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,
}

#[derive(Debug, Clone, Args)]
pub struct StorageArgs {}

#[derive(Debug, Clone, Args)]
pub struct CleanArgs {
    /// Remove unused Flatpak runtimes (`flatpak uninstall --unused`).
    #[arg(long)]
    pub unused_runtimes: bool,

    /// Delete orphaned ~/.var/app/<id> directories for uninstalled Flatpaks.
    #[arg(long)]
    pub orphans: bool,

    /// Purge Boreal media & temporary caches.
    #[arg(long)]
    pub cache: bool,
}

#[derive(Debug, Clone, Args)]
pub struct HistoryArgs {
    /// Maximum number of timeline entries to display.
    #[arg(long, default_value_t = 25)]
    pub limit: usize,
}

#[derive(Debug, Clone, Args)]
pub struct UndoArgs {
    /// Transaction ID from `boreal history` (numeric DNF5 history ID).
    pub tx_id: String,
}

#[derive(Debug, Clone, Args)]
pub struct BlueprintArgs {
    #[command(subcommand)]
    pub action: BlueprintAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BlueprintAction {
    /// Export current workstation state as canonical deterministic YAML.
    Export {
        /// Output file path (prints to stdout if omitted).
        file: Option<PathBuf>,
        /// Blueprint name metadata.
        #[arg(long)]
        name: Option<String>,
    },
    /// Audit drift between a blueprint YAML file and the live workstation (exits 12 on drift).
    Diff {
        /// Path to blueprint YAML file.
        file: PathBuf,
    },
    /// Validate and converge the workstation toward a blueprint YAML file.
    Apply {
        /// Path to blueprint YAML file.
        file: PathBuf,
    },
}

#[derive(Debug, Clone, Args)]
pub struct StatusArgs {
    /// Emit Waybar-compatible {"text","tooltip","class"} JSON.
    #[arg(long)]
    pub waybar_json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct CoexistenceArgs {
    #[command(subcommand)]
    pub action: CoexistenceAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DesktopTarget {
    Auto,
    Gnome,
    Kde,
    All,
}

#[derive(Debug, Clone, Subcommand)]
pub enum CoexistenceAction {
    /// Inspect /system-update, GNOME Software 51, and KDE Discover 6.8 state.
    Status,
    /// Enable strictly user-scoped, reversible desktop store handoff.
    Enable {
        /// Desktop environment target (auto, gnome, kde, all).
        #[arg(long, value_enum, default_value_t = DesktopTarget::Auto)]
        desktop: DesktopTarget,
    },
    /// Restore backed-up GNOME Software / KDE Discover user settings.
    Restore {
        /// Desktop environment target (auto, gnome, kde, all).
        #[arg(long, value_enum, default_value_t = DesktopTarget::Auto)]
        desktop: DesktopTarget,
    },
}

#[derive(Debug, Clone, Args)]
pub struct SyncArgs {
    /// Force full re-parse and catalog rebuild even if fingerprints match.
    #[arg(long)]
    pub force: bool,

    /// Only read local AppStream/Flatpak/overlay files (skip D-Bus RPM streaming).
    #[arg(long)]
    pub local_only: bool,

    /// Skip RPM package list streaming via dnf5daemon.
    #[arg(long)]
    pub skip_rpm: bool,

    /// Optional directory containing cli-overlay.json and id-equivalences.json.
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TuiTabArg {
    Explore,
    Installed,
    Updates,
    Cli,
    Storage,
    History,
    Blueprints,
}

#[derive(Debug, Clone, Args)]
pub struct TuiArgs {
    /// Initial active tab when opening the interactive TUI.
    #[arg(long, value_enum, default_value_t = TuiTabArg::Explore)]
    pub tab: TuiTabArg,
}
