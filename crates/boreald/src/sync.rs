// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete Fedora 45 catalog ingestion & atomic WAL generation-swap pipeline (`boreal-sync`).
//!
//! Pipeline stages:
//! - **Power & Network Guard**: Queries `NetworkManager` (`Metered`, `Connectivity`, treating
//!   captive portal `2` as offline), `UPower` (`OnBattery`), and `PowerProfiles` (`power-saver`),
//!   honoring a 24-hour max deferral while always allowing fast local-only re-indexing.
//! - **Pre-Flight Zero-Wake Check**: Stat + BLAKE3 checks across AppStream XMLs,
//!   `/usr/lib/sysimage/rpm/rpmdb.sqlite{,-wal}`, `/var/cache/libdnf5/*/repodata/repomd.xml`,
//!   Flatpak install trees, and curated overlays (`<15 ms`, zero `dnf5daemon` wake on no-op).
//! - **Stage A — AppStream**: Discovers & parses all RPM + Flatpak (Flathub OSTree + Fedora OCI)
//!   AppStream XML catalogs with 2-pass `merge="append|replace|remove"` overlays.
//! - **Stage B — Live RPM Stream**: Opens ONE ephemeral `Dnf5Backend` session (`close_session()`
//!   guaranteed) streaming available latest RPMs (`Rpm.list_fd`, `with_src: false`,
//!   `latest-limit: 1`), installed RPMs, upgrades, comps groups, and advisories (`Advisory.list`).
//! - **Stage C — Flatpak Installed & Permissions**: Reads installed Flatpak apps/runtimes &
//!   effective layered permissions/overrides via `FlatpakBackend`.
//! - **Stage D — Curated CLI Overlay + Identity Merge + 4-Pillar Trust**: Merges `cli-overlay.json`
//!   (164 curated CLI/TUI tools) and `id-equivalences.json` (33 Fedora OCI ↔ Flathub pairs) through
//!   `IdentityMerger` and `boreal_core::trust::assess_trust`.
//! - **Stage E — Atomic WAL Build & `home_cache` Materialization**: Writes all rows in a single
//!   SQLite transaction via `CatalogBuilder`, materializes the 7 `home_cache` sections (`hero`,
//!   `featured`, `verified_picks`, `cli_essentials`, `creative`, `dev_tools`, `privacy`),
//!   rebuilds/optimizes FTS5, checkpoints WAL, swaps `catalog.current`, and GCs old generations.
//! - **Stage F — Frame-1 Icon Precache & Daemon Notify**: Resolves/precaches local icons for
//!   `home_cache` entries and notifies `dev.boreal.Store1` if `boreald` is already active.

use anyhow::{Context, Result, anyhow};
use boreal_appstream::{
    AppStreamComponent, CatalogSource, CuratedTab, IdEquivalenceFile, IdEquivalenceMap,
    LocaleChain, discover_all_catalogs, fingerprint_file, load_all_catalogs,
    load_cli_overlay_with_user_override, load_curated_tabs_dir, load_id_equivalences,
    parse_cli_overlay_toml, parse_curated_tab_yaml, quick_stat_changed,
};
use boreal_backends::dnf5::{
    CompsGroup, DNF5_BUS_NAME, DNF5_IFACE_ADVISORY, DNF5_IFACE_GROUP, DNF5_IFACE_RPM, Dnf5Backend,
    DnfSessionHandle, OpenSessionOptions, StreamedRpmPackage, parse_streamed_rpm_json,
};
use boreal_backends::flatpak::{
    EffectivePermissions, FlatpakBackend, FlatpakPaths, InstalledFlatpakRef,
    installed_flatpak_binary_entries, permission_entries_from_metadata_str,
};
use boreal_backends::host::{HostProbe, detect_host_mode_offline};
use boreal_backends::traits::{RepoDescriptor, UpdateItem};
use boreal_core::paths::{RPMDB_DIR, SESSION_BUS_NAME, SESSION_BUS_PATH};
use boreal_core::trust::{
    AntiFeatureInput, ProvenanceInput, TrustInput, WaylandFitInput, assess_trust,
    is_fedora_official_rpm_origin,
};
use boreal_core::{
    AdvisoryPackage, AdvisoryRecord, AntiFeature, AppKind, BorealPaths, CatalogBuilder, CatalogDb,
    CliOverlayEntry, HomeCardDto, HostMode, IdentityMerger, InstallScope, PermissionEntry,
    SourceCandidate, SourceKind, SourcePolicyProfile, SyncStateRecord, TrustAssessment, TrustTier,
    normalize_search_key, source_bit_for, strip_desktop_suffix,
};
use boreal_media::{
    DecodedImageCache, DiskCacheConfig, DiskMediaCache, LocalIconResolver, MediaPipeline,
    MediaPipelineConfig,
};
use futures_util::StreamExt;
use rusqlite::params;
use rustix::pipe::{PipeFlags, fcntl_setpipe_size, pipe_with};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::unix::AsyncFd;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use zbus::zvariant::{Fd, OwnedValue, Value};

/// Maximum deferral window (24 hours) for metered / power-saver remote metadata refreshes.
pub const MAX_REMOTE_DEFERRAL_SECS: i64 = 24 * 60 * 60;

/// Sync engine version recorded in catalog metadata to invalidate stale catalogs after upgrades.
const CATALOG_ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical NetworkManager `Metered` constants.
pub const NM_METERED_UNKNOWN: u32 = 0;
pub const NM_METERED_YES: u32 = 1;
pub const NM_METERED_NO: u32 = 2;
pub const NM_METERED_GUESS_YES: u32 = 3;
pub const NM_METERED_GUESS_NO: u32 = 4;

/// Canonical NetworkManager `Connectivity` constants.
pub const NM_CONNECTIVITY_UNKNOWN: u32 = 0;
pub const NM_CONNECTIVITY_NONE: u32 = 1;
pub const NM_CONNECTIVITY_PORTAL: u32 = 2;
pub const NM_CONNECTIVITY_LIMITED: u32 = 3;
pub const NM_CONNECTIVITY_FULL: u32 = 4;

/// Canonical `home_cache` section keys materialized in Stage E.
pub const HOME_SECTIONS: &[&str] = &[
    "hero",
    "featured",
    "verified_picks",
    "cli_essentials",
    "creative",
    "dev_tools",
    "privacy",
];

// Compiled-in fallbacks so `boreal-sync` works cleanly even without `/usr/share/boreal` installed.
const FALLBACK_CLI_OVERLAY_JSON: &str = include_str!("../../../data/cli-overlay.json");
const FALLBACK_ID_EQUIVALENCES_JSON: &str = include_str!("../../../data/id-equivalences.json");
const FALLBACK_CURATED_TABS_YAML: &[(&str, &str)] = &[
    (
        "01-featured.yaml",
        include_str!("../../../data/curated.d/01-featured.yaml"),
    ),
    (
        "02-fedora-picks.yaml",
        include_str!("../../../data/curated.d/02-fedora-picks.yaml"),
    ),
    (
        "03-creative.yaml",
        include_str!("../../../data/curated.d/03-creative.yaml"),
    ),
    (
        "04-dev-systems.yaml",
        include_str!("../../../data/curated.d/04-dev-systems.yaml"),
    ),
    (
        "05-privacy.yaml",
        include_str!("../../../data/curated.d/05-privacy.yaml"),
    ),
    (
        "06-ai-tools.yaml",
        include_str!("../../../data/curated.d/06-ai-tools.yaml"),
    ),
];

/// Configuration for executing [`run_sync`].
#[derive(Debug, Clone)]
pub struct SyncConfig {
    pub paths: BorealPaths,
    pub data_dir: Option<PathBuf>,
    pub force: bool,
    pub local_only: bool,
    pub skip_rpm: bool,
    pub respect_metered: bool,
    pub respect_power_saver: bool,
    pub precache_icons: bool,
    pub notify_daemon: bool,
    pub locale: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            paths: BorealPaths::resolve(),
            data_dir: None,
            force: false,
            local_only: false,
            skip_rpm: false,
            respect_metered: true,
            respect_power_saver: true,
            precache_icons: true,
            notify_daemon: true,
            locale: None,
        }
    }
}

/// Snapshot of system network & power policy queried via System D-Bus.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerNetworkState {
    pub metered: Option<u32>,
    pub connectivity: Option<u32>,
    pub on_battery: Option<bool>,
    pub power_profile: Option<String>,
}

/// Pure decision produced by [`evaluate_sync_guard`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncGuardDecision {
    pub allow_remote_refresh: bool,
    pub is_offline: bool,
    pub is_captive_portal: bool,
    pub is_metered: bool,
    pub is_power_saver: bool,
    pub deferral_expired_24h: bool,
    pub reason: String,
}

/// Per-stage wall-clock timing breakdown (milliseconds).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncStageTimings {
    pub guard_ms: u64,
    pub preflight_ms: u64,
    pub stage_a_appstream_ms: u64,
    pub stage_b_rpm_ms: u64,
    pub stage_c_flatpak_ms: u64,
    pub stage_d_merge_ms: u64,
    pub stage_e_db_build_ms: u64,
    pub stage_f_media_notify_ms: u64,
    pub total_ms: u64,
}

/// Structured summary returned by [`run_sync`] and emitted by `boreal-sync --json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncSummary {
    pub generation: u64,
    pub db_path: Option<PathBuf>,
    pub db_size_bytes: u64,
    pub skipped_unchanged: bool,
    pub locale_tag: String,
    pub data_source: String,
    pub guard: Option<SyncGuardDecision>,
    pub appstream_sources_count: usize,
    pub appstream_components_count: usize,
    pub appstream_merges_applied: usize,
    pub rpm_available_count: usize,
    pub rpm_installed_count: usize,
    pub rpm_upgrades_count: usize,
    pub comps_groups_count: usize,
    pub advisories_count: usize,
    pub flatpak_installed_apps_count: usize,
    pub flatpak_installed_runtimes_count: usize,
    pub cli_overlay_count: usize,
    pub id_equivalences_count: usize,
    pub apps_inserted: u64,
    pub packages_inserted: u64,
    pub binaries_inserted: u64,
    pub permissions_inserted: u64,
    pub anti_features_inserted: u64,
    pub home_cache_sections: BTreeMap<String, usize>,
    pub icons_precached: usize,
    pub daemon_notified: bool,
    pub gc_removed_generations: Vec<u64>,
    pub warnings: Vec<String>,
    pub timings: SyncStageTimings,
}

/// Pure, testable NetworkManager / UPower / PowerProfiles guard evaluator.
///
/// Enforces:
/// - Captive portal (`Connectivity == 2`) is strictly treated as offline (never sends remote pulls!).
/// - Metered (`1`, `3`) or power-saver (`power-saver` / `OnBattery`) skips remote refresh while
///   allowing fast local-only `rpmdb`/AppStream re-indexing, unless the 24-hour max deferral
///   window has elapsed on a live online connection.
pub fn evaluate_sync_guard(
    state: &PowerNetworkState,
    respect_metered: bool,
    respect_power_saver: bool,
    local_only: bool,
    last_remote_sync_at: Option<i64>,
    now_secs: i64,
) -> SyncGuardDecision {
    let is_captive_portal = state.connectivity == Some(NM_CONNECTIVITY_PORTAL);
    let is_offline = matches!(
        state.connectivity,
        Some(NM_CONNECTIVITY_NONE | NM_CONNECTIVITY_PORTAL | NM_CONNECTIVITY_LIMITED)
    );
    let is_metered = matches!(state.metered, Some(NM_METERED_YES | NM_METERED_GUESS_YES));
    let is_power_saver = state
        .power_profile
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case("power-saver"))
        || state.on_battery == Some(true);

    let deferral_expired_24h = match last_remote_sync_at {
        None => true,
        Some(ts) => now_secs.saturating_sub(ts) >= MAX_REMOTE_DEFERRAL_SECS,
    };

    if local_only {
        return SyncGuardDecision {
            allow_remote_refresh: false,
            is_offline,
            is_captive_portal,
            is_metered,
            is_power_saver,
            deferral_expired_24h: false,
            reason: "local-only mode requested; running local catalog re-index only".to_string(),
        };
    }

    if is_captive_portal {
        return SyncGuardDecision {
            allow_remote_refresh: false,
            is_offline: true,
            is_captive_portal: true,
            is_metered,
            is_power_saver,
            deferral_expired_24h: false,
            reason: "captive portal detected (NetworkManager Connectivity=2); treating as offline"
                .to_string(),
        };
    }

    if is_offline {
        return SyncGuardDecision {
            allow_remote_refresh: false,
            is_offline: true,
            is_captive_portal: false,
            is_metered,
            is_power_saver,
            deferral_expired_24h: false,
            reason: format!(
                "network offline or limited (Connectivity={:?}); local re-index only",
                state.connectivity
            ),
        };
    }

    let blocked_by_metered = respect_metered && is_metered;
    let blocked_by_power = respect_power_saver && is_power_saver;

    if blocked_by_metered || blocked_by_power {
        if deferral_expired_24h {
            return SyncGuardDecision {
                allow_remote_refresh: true,
                is_offline: false,
                is_captive_portal: false,
                is_metered,
                is_power_saver,
                deferral_expired_24h: true,
                reason: "24h max deferral elapsed; permitting remote refresh despite metered/power-saver policy"
                    .to_string(),
            };
        }
        let reason = match (blocked_by_metered, blocked_by_power) {
            (true, true) => {
                "metered network and battery/power-saver active; deferring remote refresh (local re-index continues)"
            }
            (true, false) => {
                "metered network detected; deferring remote refresh (local re-index continues)"
            }
            (false, true) => {
                "power-saver or battery active; deferring remote refresh (local re-index continues)"
            }
            (false, false) => unreachable!(),
        };
        return SyncGuardDecision {
            allow_remote_refresh: false,
            is_offline: false,
            is_captive_portal: false,
            is_metered,
            is_power_saver,
            deferral_expired_24h: false,
            reason: reason.to_string(),
        };
    }

    SyncGuardDecision {
        allow_remote_refresh: true,
        is_offline: false,
        is_captive_portal: false,
        is_metered,
        is_power_saver,
        deferral_expired_24h: false,
        reason: "unmetered AC/online session; remote and local sync enabled".to_string(),
    }
}

/// Query NetworkManager (`Metered`, `Connectivity`), UPower (`OnBattery`), and PowerProfiles
/// (`ActiveProfile`) over System D-Bus with graceful fallback on missing services.
pub async fn query_power_network_state() -> PowerNetworkState {
    let probe = async {
        let Ok(conn) = zbus::Connection::system().await else {
            return PowerNetworkState::default();
        };

        let (metered, connectivity) = async {
            let Ok(proxy) = zbus::Proxy::new(
                &conn,
                "org.freedesktop.NetworkManager",
                "/org/freedesktop/NetworkManager",
                "org.freedesktop.NetworkManager",
            )
            .await
            else {
                return (None, None);
            };
            let m = proxy.get_property::<u32>("Metered").await.ok();
            let c = proxy.get_property::<u32>("Connectivity").await.ok();
            (m, c)
        }
        .await;

        let on_battery = async {
            let proxy = zbus::Proxy::new(
                &conn,
                "org.freedesktop.UPower",
                "/org/freedesktop/UPower",
                "org.freedesktop.UPower",
            )
            .await
            .ok()?;
            proxy.get_property::<bool>("OnBattery").await.ok()
        }
        .await;

        let power_profile = async {
            for (bus, path, iface) in [
                (
                    "org.freedesktop.UPower.PowerProfiles",
                    "/org/freedesktop/UPower/PowerProfiles",
                    "org.freedesktop.UPower.PowerProfiles",
                ),
                (
                    "net.hadess.PowerProfiles",
                    "/net/hadess/PowerProfiles",
                    "net.hadess.PowerProfiles",
                ),
            ] {
                if let Ok(proxy) = zbus::Proxy::new(&conn, bus, path, iface).await
                    && let Ok(profile) = proxy.get_property::<String>("ActiveProfile").await
                    && !profile.trim().is_empty()
                {
                    return Some(profile);
                }
            }
            None
        }
        .await;

        PowerNetworkState {
            metered,
            connectivity,
            on_battery,
            power_profile,
        }
    };

    tokio::time::timeout(Duration::from_secs(2), probe)
        .await
        .unwrap_or_default()
}

/// Auto-detect Boreal's curated data directory (`cli-overlay.json`, `id-equivalences.json`, `curated.d/`).
///
/// Priority:
/// 1. Explicit `--data-dir`
/// 2. `./data`
/// 3. `/usr/share/boreal`
/// 4. Workspace `data/` (relative to `CARGO_MANIFEST_DIR` for dev/test invocations)
/// 5. `None` -> compiled-in fallback assets
pub fn resolve_data_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit
        && dir.is_dir()
    {
        return Some(dir.to_path_buf());
    }

    let candidates = [
        PathBuf::from("data"),
        PathBuf::from("/usr/share/boreal"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data"),
    ];

    candidates.into_iter().find(|cand| {
        cand.join("cli-overlay.json").is_file()
            || cand.join("cli-overlay.json.zst").is_file()
            || cand.join("id-equivalences.json").is_file()
    })
}

/// Curated data bundle loaded in Stage D.
struct CuratedDataBundle {
    source_label: String,
    fingerprint_hex: String,
    cli_overlay: Vec<CliOverlayEntry>,
    id_equivalences: IdEquivalenceMap,
    curated_tabs: Vec<CuratedTab>,
}

fn load_curated_data(paths: &BorealPaths, data_dir: Option<&Path>) -> Result<CuratedDataBundle> {
    let user_toml = paths.config_dir.join("cli-overlay.toml");
    let user_toml_opt = user_toml.is_file().then_some(user_toml.as_path());

    let mut hasher = blake3::Hasher::new();

    let (source_label, cli_overlay, id_equivalences, curated_tabs) = if let Some(dir) = data_dir {
        let cli_path = if dir.join("cli-overlay.json").is_file() {
            Some(dir.join("cli-overlay.json"))
        } else if dir.join("cli-overlay.json.zst").is_file() {
            Some(dir.join("cli-overlay.json.zst"))
        } else {
            None
        };

        let cli_entries = if let Some(ref p) = cli_path {
            hash_file_into(&mut hasher, p);
            load_cli_overlay_with_user_override(p, user_toml_opt)
                .with_context(|| format!("failed to load CLI overlay from {}", p.display()))?
        } else {
            hasher.update(FALLBACK_CLI_OVERLAY_JSON.as_bytes());
            load_fallback_cli_overlay(user_toml_opt)?
        };

        let eq_path = dir.join("id-equivalences.json");
        let id_map = if eq_path.is_file() {
            hash_file_into(&mut hasher, &eq_path);
            load_id_equivalences(&eq_path).with_context(|| {
                format!("failed to load id-equivalences from {}", eq_path.display())
            })?
        } else {
            hasher.update(FALLBACK_ID_EQUIVALENCES_JSON.as_bytes());
            load_fallback_id_equivalences()?
        };

        let curated_dir = dir.join("curated.d");
        let tabs = if curated_dir.is_dir() {
            if let Ok(rd) = fs::read_dir(&curated_dir) {
                let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                files.sort();
                for f in files {
                    if f.is_file() {
                        hash_file_into(&mut hasher, &f);
                    }
                }
            }
            load_curated_tabs_dir(&curated_dir).unwrap_or_else(|_| load_fallback_curated_tabs())
        } else {
            for (_, body) in FALLBACK_CURATED_TABS_YAML {
                hasher.update(body.as_bytes());
            }
            load_fallback_curated_tabs()
        };

        (dir.display().to_string(), cli_entries, id_map, tabs)
    } else {
        hasher.update(FALLBACK_CLI_OVERLAY_JSON.as_bytes());
        hasher.update(FALLBACK_ID_EQUIVALENCES_JSON.as_bytes());
        for (_, body) in FALLBACK_CURATED_TABS_YAML {
            hasher.update(body.as_bytes());
        }
        (
            "compiled-fallback".to_string(),
            load_fallback_cli_overlay(user_toml_opt)?,
            load_fallback_id_equivalences()?,
            load_fallback_curated_tabs(),
        )
    };

    if let Some(u) = user_toml_opt {
        hash_file_into(&mut hasher, u);
    }

    Ok(CuratedDataBundle {
        source_label,
        fingerprint_hex: hasher.finalize().to_hex().to_string(),
        cli_overlay,
        id_equivalences,
        curated_tabs,
    })
}

fn load_fallback_cli_overlay(user_toml_path: Option<&Path>) -> Result<Vec<CliOverlayEntry>> {
    let mut entries: Vec<CliOverlayEntry> = serde_json::from_str(FALLBACK_CLI_OVERLAY_JSON)
        .context("invalid compiled fallback cli-overlay.json")?;

    if let Some(user_path) = user_toml_path
        && user_path.is_file()
    {
        let content = fs::read_to_string(user_path)?;
        let user_entries = parse_cli_overlay_toml(&content)?;
        let mut by_rpm: HashMap<String, usize> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.rpm.to_ascii_lowercase(), i))
            .collect();
        for ue in user_entries {
            let key = ue.rpm.to_ascii_lowercase();
            if let Some(&idx) = by_rpm.get(&key) {
                entries[idx] = ue;
            } else {
                let idx = entries.len();
                by_rpm.insert(key, idx);
                entries.push(ue);
            }
        }
    }
    Ok(entries)
}

fn load_fallback_id_equivalences() -> Result<IdEquivalenceMap> {
    let parsed: IdEquivalenceFile = serde_json::from_str(FALLBACK_ID_EQUIVALENCES_JSON)
        .context("invalid compiled fallback id-equivalences.json")?;
    Ok(IdEquivalenceMap::from_entries(parsed.equivalences)?)
}

fn load_fallback_curated_tabs() -> Vec<CuratedTab> {
    let mut tabs = Vec::new();
    for (name, yaml) in FALLBACK_CURATED_TABS_YAML {
        match parse_curated_tab_yaml(yaml) {
            Ok(tab) => tabs.push(tab),
            Err(err) => warn!(file = *name, error = %err, "failed to parse fallback curated tab"),
        }
    }
    tabs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    tabs
}

fn hash_file_into(hasher: &mut blake3::Hasher, path: &Path) {
    if let Ok(bytes) = fs::read(path) {
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update(&bytes);
    }
}

/// Optional test/harness overrides allowing deterministic synthetic sync tests without touching
/// live Fedora system directories.
#[derive(Default)]
struct SyncRuntimeOverrides {
    appstream_sources: Option<Vec<CatalogSource>>,
    flatpak_paths: Option<FlatpakPaths>,
    power_network: Option<PowerNetworkState>,
    host_mode: Option<HostMode>,
    skip_flatpak_cli_updates: bool,
}

fn homebrew_installed() -> bool {
    if Path::new("/home/linuxbrew/.linuxbrew/bin/brew").is_file()
        || Path::new("/opt/homebrew/bin/brew").is_file()
        || Path::new("/usr/local/bin/brew").is_file()
        || Path::new("/usr/bin/brew").is_file()
    {
        return true;
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join("brew").is_file() {
                return true;
            }
        }
    }
    false
}

/// Collect cached Flatpak summary permissions keyed by lowercase `(origin, app_id)` for all
/// Flatpak AppStream origins.
fn collect_cached_flatpak_permissions(
    backend: &FlatpakBackend,
    components: &[AppStreamComponent],
) -> HashMap<(String, String), Vec<PermissionEntry>> {
    let native_arch = boreal_appstream::native_flatpak_arch().to_string();
    let mut keys: HashSet<(InstallScope, String, String)> = HashSet::new();
    for comp in components
        .iter()
        .filter(|c| c.source_kind == SourceKind::Flatpak)
    {
        let arch = comp
            .bundle
            .as_ref()
            .and_then(|b| b.ref_string.split('/').nth(2))
            .filter(|a| !a.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| native_arch.clone());
        keys.insert((comp.scope, comp.origin.clone(), arch));
    }
    let mut out: HashMap<(String, String), Vec<PermissionEntry>> = HashMap::new();
    for (scope, origin, arch) in keys {
        for (app_id, metadata) in backend.cached_summary_app_metadata(scope, &origin, &arch) {
            let entries = permission_entries_from_metadata_str(&metadata);
            if entries.is_empty() {
                continue;
            }
            out.entry((origin.to_ascii_lowercase(), app_id.to_ascii_lowercase()))
                .or_insert(entries);
        }
    }
    out
}

/// Execute the full Fedora 45 catalog sync & atomic WAL generation-swap pipeline.
pub async fn run_sync(config: SyncConfig) -> Result<SyncSummary> {
    run_sync_internal(config, SyncRuntimeOverrides::default()).await
}

async fn run_sync_internal(
    config: SyncConfig,
    overrides: SyncRuntimeOverrides,
) -> Result<SyncSummary> {
    let t_total = Instant::now();
    config.paths.ensure_dirs()?;

    let now_secs = jiff::Timestamp::now().as_second();
    let locale = config
        .locale
        .as_deref()
        .map(LocaleChain::from_locale)
        .unwrap_or_else(LocaleChain::from_env);
    let locale_tag = locale.primary_tag().to_string();

    let mut summary = SyncSummary {
        locale_tag: locale_tag.clone(),
        ..Default::default()
    };

    // ------------------------------------------------------------------------
    // Guard: Power & NetworkManager Check
    // ------------------------------------------------------------------------
    let t_guard = Instant::now();
    let prev_db = CatalogDb::open_current(&config.paths).ok();
    let last_remote_sync_at = prev_db
        .as_ref()
        .and_then(|db| db.get_meta("last_remote_sync_at").ok().flatten())
        .and_then(|s| s.parse::<i64>().ok());

    let pn_state = match overrides.power_network {
        Some(s) => s,
        None => query_power_network_state().await,
    };
    let guard_decision = evaluate_sync_guard(
        &pn_state,
        config.respect_metered,
        config.respect_power_saver,
        config.local_only,
        last_remote_sync_at,
        now_secs,
    );
    summary.guard = Some(guard_decision.clone());
    summary.timings.guard_ms = t_guard.elapsed().as_millis() as u64;
    debug!(?guard_decision, "evaluated sync power/network guard");

    // ------------------------------------------------------------------------
    // Pre-Flight Zero-Wake Check (<15 ms, zero dnf5daemon wake!)
    // ------------------------------------------------------------------------
    let t_preflight = Instant::now();
    let resolved_data_dir = resolve_data_dir(config.data_dir.as_deref());
    let data_fp_hex = compute_data_overlay_fingerprint(&config.paths, resolved_data_dir.as_deref());

    let flatpak_backend = match &overrides.flatpak_paths {
        Some(p) => FlatpakBackend::with_paths(p.clone()),
        None => FlatpakBackend::new(),
    };
    let flatpak_footprint = stat_flatpak_footprint(flatpak_backend.paths());

    let preflight_sources = match &overrides.appstream_sources {
        Some(s) => s.clone(),
        None => discover_all_catalogs(false),
    };

    let rpmdb_stat = stat_file_meta(Path::new(RPMDB_DIR).join("rpmdb.sqlite").as_path());
    let rpmdb_wal_stat = stat_file_meta(Path::new(RPMDB_DIR).join("rpmdb.sqlite-wal").as_path());
    let repomd_fp = if !config.skip_rpm && overrides.appstream_sources.is_none() {
        Some(fingerprint_repomd_files(Path::new("/var/cache/libdnf5")))
    } else {
        None
    };

    if !config.force
        && let Some(ref db) = prev_db
        && is_catalog_unchanged(
            db,
            &config,
            &locale_tag,
            &data_fp_hex,
            &preflight_sources,
            &flatpak_footprint,
            &rpmdb_stat,
            &rpmdb_wal_stat,
            repomd_fp.as_ref(),
            &guard_decision,
        )
    {
        summary.skipped_unchanged = true;
        summary.generation = db.generation().unwrap_or(0);
        summary.db_path = Some(db.db_path().to_path_buf());
        summary.db_size_bytes = fs::metadata(db.db_path()).map(|m| m.len()).unwrap_or(0);
        if let Ok(stats) = db.catalog_stats() {
            summary.apps_inserted = stats.apps_count;
            summary.packages_inserted = stats.packages_count;
            summary.binaries_inserted = stats.binaries_count;
            summary.advisories_count = stats.advisories_count as usize;
        }
        summary.data_source = resolved_data_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "compiled-fallback".to_string());
        summary.appstream_sources_count = preflight_sources.len();
        summary.timings.preflight_ms = t_preflight.elapsed().as_millis() as u64;
        summary.timings.total_ms = t_total.elapsed().as_millis() as u64;
        info!(
            generation = summary.generation,
            preflight_ms = summary.timings.preflight_ms,
            "catalog unchanged; skipped full sync with zero daemon wake"
        );
        return Ok(summary);
    }
    drop(prev_db);
    summary.timings.preflight_ms = t_preflight.elapsed().as_millis() as u64;

    // ------------------------------------------------------------------------
    // Stage A — AppStream Discovery & Streaming Parse (2-Pass Merge)
    // ------------------------------------------------------------------------
    let t_stage_a = Instant::now();
    let appstream_sources: Vec<CatalogSource> = match overrides.appstream_sources {
        Some(mut srcs) => {
            for s in &mut srcs {
                if s.fingerprint.is_none() {
                    s.fingerprint = fingerprint_file(&s.xml_path).ok();
                }
            }
            srcs
        }
        None => discover_all_catalogs(true),
    };
    summary.appstream_sources_count = appstream_sources.len();

    let mut icon_dirs_by_origin: HashMap<(SourceKind, String), Vec<PathBuf>> = HashMap::new();
    for src in &appstream_sources {
        let entry = icon_dirs_by_origin
            .entry((src.source_kind, src.origin.to_ascii_lowercase()))
            .or_default();
        for dir in &src.icon_dirs {
            if !entry.contains(dir) {
                entry.push(dir.clone());
            }
        }
    }

    let loaded_appstream = load_all_catalogs(&appstream_sources, &locale)
        .context("Stage A: AppStream catalog loading failed")?;
    summary.appstream_components_count = loaded_appstream.components.len();
    summary.appstream_merges_applied = loaded_appstream.merge_stats.appended
        + loaded_appstream.merge_stats.replaced
        + loaded_appstream.merge_stats.removed;
    if loaded_appstream.total_skipped_malformed > 0 {
        summary.warnings.push(format!(
            "skipped {} malformed AppStream component(s)",
            loaded_appstream.total_skipped_malformed
        ));
    }
    summary.timings.stage_a_appstream_ms = t_stage_a.elapsed().as_millis() as u64;

    // ------------------------------------------------------------------------
    // Stage B — Live RPM Stream (ONE Ephemeral Dnf5Backend Session)
    // ------------------------------------------------------------------------
    let t_stage_b = Instant::now();
    let (host_mode, has_dnf5daemon, has_homebrew) = if let Some(mode) = overrides.host_mode {
        (mode, false, false)
    } else if config.skip_rpm {
        // Fast host mode check without unnecessary D-Bus calls when skipping RPM.
        // Uses `/etc/os-release` + `/etc/fedora-release` so non-Fedora hosts do not
        // claim `MutableFedora` (and skip RPM/Atomic paths).
        let mode = detect_host_mode_offline();
        let has_brew = homebrew_installed();
        (mode, false, has_brew)
    } else {
        let profile = HostProbe::detect().await;
        (profile.mode, profile.has_dnf5daemon, profile.has_homebrew)
    };

    let repo_descriptors: HashMap<String, RepoDescriptor> = if !config.skip_rpm {
        Dnf5Backend::scan_repo_files()
            .into_iter()
            .map(|r| (r.id.to_ascii_lowercase(), r))
            .collect()
    } else {
        HashMap::new()
    };

    let rpm_stream_data = if host_mode == HostMode::MutableFedora
        && !config.skip_rpm
        && has_dnf5daemon
    {
        match fetch_live_rpm_stage_b().await {
            Ok(data) => {
                summary.rpm_available_count = data.available.len();
                summary.rpm_installed_count = data.installed.len();
                summary.rpm_upgrades_count = data.upgrades.len();
                summary.comps_groups_count = data.groups.len();
                summary.advisories_count = data.advisories.len();
                Some(data)
            }
            Err(err) => {
                warn!(error = %err, "Stage B live RPM stream failed; continuing with AppStream + Flatpak + CLI overlay");
                summary
                    .warnings
                    .push(format!("Stage B live RPM stream unavailable: {err}"));
                None
            }
        }
    } else {
        None
    };
    summary.timings.stage_b_rpm_ms = t_stage_b.elapsed().as_millis() as u64;

    // ------------------------------------------------------------------------
    // Stage C — Flatpak Installed Apps/Runtimes & Effective Permissions
    // ------------------------------------------------------------------------
    let t_stage_c = Instant::now();
    let flatpak_refs = flatpak_backend
        .list_installed_refs(true)
        .unwrap_or_else(|err| {
            warn!(error = %err, "Stage C failed to enumerate Flatpak refs");
            Vec::new()
        });
    summary.flatpak_installed_apps_count = flatpak_refs.iter().filter(|r| !r.is_runtime).count();
    summary.flatpak_installed_runtimes_count = flatpak_refs.iter().filter(|r| r.is_runtime).count();

    let flatpak_perms: HashMap<String, EffectivePermissions> =
        flatpak_backend.get_all_effective_permissions(&flatpak_refs);
    let flatpak_remote_perms =
        collect_cached_flatpak_permissions(&flatpak_backend, &loaded_appstream.components);

    let flatpak_updates: HashMap<(String, InstallScope), UpdateItem> =
        if overrides.skip_flatpak_cli_updates {
            HashMap::new()
        } else {
            flatpak_backend
                .list_cached_updates_for_refs(&flatpak_refs)
                .into_iter()
                .map(|u| ((u.pkg_name.to_ascii_lowercase(), u.scope), u))
                .collect()
        };
    summary.timings.stage_c_flatpak_ms = t_stage_c.elapsed().as_millis() as u64;

    // ------------------------------------------------------------------------
    // Stage D — Curated CLI Overlay + Identity Merge + 4-Pillar Trust
    // ------------------------------------------------------------------------
    let t_stage_d = Instant::now();
    let curated = load_curated_data(&config.paths, resolved_data_dir.as_deref())?;
    summary.data_source = curated.source_label.clone();
    summary.cli_overlay_count = curated.cli_overlay.len();
    summary.id_equivalences_count = curated.id_equivalences.len();

    let policy_profile = match host_mode {
        HostMode::MutableFedora => SourcePolicyProfile::FedoraBalanced,
        HostMode::AtomicRpmOstree | HostMode::AtomicBootc | HostMode::UniversalBlue => {
            SourcePolicyProfile::AtomicDefault
        }
        HostMode::Unsupported => SourcePolicyProfile::AtomicDefault,
    };
    let mut merger = IdentityMerger::new(policy_profile);
    for eq in curated.id_equivalences.entries() {
        for alias in &eq.aliases {
            merger.with_equivalence(alias, &eq.canonical_id);
        }
    }

    // Index RPM stream data by lowercase pkg_name.
    let mut rpm_index = build_rpm_index(rpm_stream_data.as_ref());
    let mut pkg_to_comps_group: HashMap<String, String> = HashMap::new();
    let mut pkg_security_cves: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(ref rpm_data) = rpm_stream_data {
        for grp in &rpm_data.groups {
            for pkg in &grp.packages {
                pkg_to_comps_group
                    .entry(pkg.to_ascii_lowercase())
                    .or_insert_with(|| grp.group_id.clone());
            }
        }
        for adv in &rpm_data.advisories {
            if adv.advisory_type == "security" {
                for p in &adv.packages {
                    if p.affects_installed {
                        let slot = pkg_security_cves
                            .entry(p.pkg_name.to_ascii_lowercase())
                            .or_default();
                        for cve in &adv.cve_ids {
                            if !slot.contains(cve) {
                                slot.push(cve.clone());
                            }
                        }
                        if adv.cve_ids.is_empty() && !slot.contains(&adv.advisory_id) {
                            slot.push(adv.advisory_id.clone());
                        }
                    }
                }
            }
        }
    }

    // Index installed Flatpaks by lowercase app_id.
    let mut fp_installed_by_id: HashMap<String, Vec<&InstalledFlatpakRef>> = HashMap::new();
    for r in &flatpak_refs {
        fp_installed_by_id
            .entry(r.app_id.to_ascii_lowercase())
            .or_default()
            .push(r);
    }

    let mut candidates: Vec<SourceCandidate> =
        Vec::with_capacity(loaded_appstream.components.len() + curated.cli_overlay.len() + 64);
    let mut candidate_extras: HashMap<String, CandidateExtra> = HashMap::new();
    let mut claimed_rpms: HashSet<String> = HashSet::new();
    let mut rpm_pkg_to_appstream_id: HashMap<String, String> = HashMap::new();
    let mut matched_installed_flatpaks: HashSet<(String, InstallScope)> = HashSet::new();

    // D1: AppStream components -> SourceCandidates + CandidateExtras
    for comp in &loaded_appstream.components {
        let icon_dirs = icon_dirs_by_origin
            .get(&(comp.source_kind, comp.origin.to_ascii_lowercase()))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let (cand, extra) = build_candidate_from_appstream(
            comp,
            icon_dirs,
            &rpm_index,
            &repo_descriptors,
            &pkg_to_comps_group,
            &pkg_security_cves,
            &fp_installed_by_id,
            &flatpak_perms,
            &flatpak_remote_perms,
            &flatpak_updates,
            flatpak_backend.paths(),
            &mut claimed_rpms,
            &mut matched_installed_flatpaks,
        );

        if comp.source_kind == SourceKind::Rpm {
            for pkg in &comp.pkgnames {
                rpm_pkg_to_appstream_id
                    .entry(pkg.to_ascii_lowercase())
                    .or_insert_with(|| comp.canonical_id().to_string());
            }
        }

        let key = candidate_extra_key(&cand);
        candidate_extras.entry(key).or_insert(extra);
        candidates.push(cand);
    }

    // D2: Any installed Flatpak apps absent from AppStream XML still appear cleanly!
    for r in flatpak_refs.iter().filter(|r| !r.is_runtime) {
        let key_tuple = (r.app_id.to_ascii_lowercase(), r.scope);
        if matched_installed_flatpaks.contains(&key_tuple) {
            continue;
        }
        let eff = flatpak_perms.get(&r.app_id);
        let upd = flatpak_updates.get(&key_tuple);
        let (cand, extra) =
            build_candidate_from_orphan_flatpak(r, eff, upd, flatpak_backend.paths());
        let key = candidate_extra_key(&cand);
        candidate_extras.entry(key).or_insert(extra);
        candidates.push(cand);
    }

    // D3: Curated CLI overlay (164 tools) -> SourceCandidates
    for entry in &curated.cli_overlay {
        let rpm_lc = entry.rpm.to_ascii_lowercase();
        claimed_rpms.insert(rpm_lc.clone());
        let rpm_info = rpm_index.get(&rpm_lc);
        let linked_appstream_id = rpm_pkg_to_appstream_id.get(&rpm_lc).cloned();

        let (cand, extra) = build_candidate_from_cli_overlay(
            entry,
            rpm_info,
            linked_appstream_id.as_deref(),
            &repo_descriptors,
            &pkg_to_comps_group,
            &pkg_security_cves,
        );
        let key = candidate_extra_key(&cand);
        candidate_extras.entry(key).or_insert(extra);
        candidates.push(cand);

        // Include Homebrew secondary candidate only when Homebrew is actually installed.
        if has_homebrew
            && let Some(ref formula) = entry.homebrew
            && !formula.trim().is_empty()
        {
            let (brew_cand, brew_extra) =
                build_homebrew_cli_candidate(entry, formula, linked_appstream_id.as_deref());
            let bkey = candidate_extra_key(&brew_cand);
            candidate_extras.entry(bkey).or_insert(brew_extra);
            candidates.push(brew_cand);
        }
    }

    // D4: Run 3-Stage Canonical Identity & Deduplication Merger
    let merged_apps = merger.merge(candidates);
    summary.timings.stage_d_merge_ms = t_stage_d.elapsed().as_millis() as u64;

    // ------------------------------------------------------------------------
    // Stage E — Atomic WAL Build & `home_cache` Materialization
    // ------------------------------------------------------------------------
    let t_stage_e = Instant::now();
    let mut builder = CatalogBuilder::begin(&config.paths)
        .context("Stage E: failed to begin CatalogBuilder generation")?;

    // Wrap all inserts in a single explicit SQLite transaction for maximum throughput.
    builder.connection_mut().execute_batch("BEGIN IMMEDIATE")?;

    let mut inserted_canonical_ids: HashSet<String> = HashSet::with_capacity(merged_apps.len() * 2);
    let mut inserted_packages: HashSet<PkgUniqueKey> =
        HashSet::with_capacity(merged_apps.len() * 2);

    // Track materialized card info for fast Stage E `home_cache` assembly.
    let mut app_cards_by_canon: HashMap<String, HomeCardMeta> = HashMap::new();
    let mut app_canon_by_pkg: HashMap<String, String> = HashMap::new();

    let mut apps_count = 0u64;
    let mut pkgs_count = 0u64;
    let mut bins_count = 0u64;
    let mut perms_count = 0u64;
    let mut af_count = 0u64;

    // Prepare bulk SQL statements once inside the active transaction for zero re-parse overhead
    // and lossless deduplication of redundant columns (`name_en`, `summary_en`, `packages.summary`,
    // `packages.homepage_url`, `packages.provenance_json`, compact `search_docs` & `search_short_docs`).
    {
        let conn = builder.connection_mut();
        let mut stmt_insert_app = conn.prepare(
            "INSERT INTO apps (
                canonical_id, app_kind, display_name, name_norm, name_en,
                summary, summary_en, description_md, developer_name, homepage_url,
                vcs_url, bugtracker_url, license_spdx, is_foss, trust_tier, is_verified,
                verify_method, verify_detail, source_mask, installed_mask, has_update,
                has_security_update, icon_local_path, icon_remote_url, accent_color_hex,
                screenshots_json, categories_pipe, oars_rating_json, popularity_score,
                desktop_id, aliases_pipe, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30,
                ?31, ?32
             )",
        )?;
        let mut stmt_insert_pkg = conn.prepare(
            "INSERT INTO packages (
                app_id, source_kind, origin, pkg_name, pkg_name_norm, arch, scope,
                branch, ref_string, is_installed, installed_evr, available_evr, has_update,
                install_reason, download_bytes, install_bytes, license_spdx, summary,
                homepage_url, source_rpm, comps_group, flatpak_runtime, flatpak_eol,
                build_time, install_time, provenance_json
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26
             )",
        )?;
        let mut stmt_insert_bin = conn.prepare(
            "INSERT INTO binaries (bin_name, bin_name_norm, full_path, package_id, app_id, is_primary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(bin_name, package_id) DO UPDATE SET
                full_path = excluded.full_path,
                is_primary = MAX(binaries.is_primary, excluded.is_primary)",
        )?;
        let mut stmt_insert_perm = conn.prepare(
            "INSERT INTO app_permissions (
                app_id, package_id, perm_category, perm_target, access_mode,
                risk_tier, is_overridden, source
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(package_id, perm_category, perm_target, source) DO UPDATE SET
                access_mode = excluded.access_mode,
                risk_tier = excluded.risk_tier,
                is_overridden = excluded.is_overridden",
        )?;
        let mut stmt_insert_af = conn.prepare(
            "INSERT INTO app_anti_features (
                app_id, package_id, code, severity, evidence_url, detail, detected_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut stmt_insert_sdoc = conn.prepare(
            "INSERT INTO search_docs (
                app_id, name_text, bin_text, pkg_text, summary_text,
                keywords_text, categories_text, desc_text
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        let mut stmt_insert_short =
            conn.prepare("INSERT INTO search_short_docs (app_id, ident_text) VALUES (?1, ?2)")?;

        // E1: Insert all merged canonical apps (AppStream + Flatpak + Curated CLI).
        for merged in &merged_apps {
            if !inserted_canonical_ids.insert(merged.canonical_id.clone()) {
                continue;
            }
            let primary_cand = &merged.sources[merged.primary_source_index].candidate;
            let primary_extra = candidate_extras.get(&candidate_extra_key(primary_cand));

            let has_security_update = merged.sources.iter().any(|rc| {
                candidate_extras
                    .get(&candidate_extra_key(&rc.candidate))
                    .is_some_and(|ex| ex.has_security_update)
            });

            let display_name = if merged.display_name.trim().is_empty() {
                merged.canonical_id.clone()
            } else {
                merged.display_name.clone()
            };
            let name_norm = normalize_search_key(&display_name);

            // Deduplicate `name_en` / `summary_en`: store empty string when identical to active
            // `display_name` / `summary`.
            let name_en_raw = primary_extra
                .map(|e| e.name_en.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&display_name);
            let name_en_stored = if name_en_raw == display_name {
                ""
            } else {
                name_en_raw
            };
            let summary_en_raw = primary_extra
                .map(|e| e.summary_en.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&merged.summary);
            let summary_en_stored = if summary_en_raw == merged.summary {
                ""
            } else {
                summary_en_raw
            };

            let oars_rating_json = merged.sources.iter().find_map(|rc| {
                candidate_extras
                    .get(&candidate_extra_key(&rc.candidate))
                    .and_then(|e| e.oars_rating_json.as_deref())
            });
            let screenshots_json = if merged.screenshots.is_empty() {
                None
            } else {
                let capped = &merged.screenshots[..merged.screenshots.len().min(6)];
                Some(serde_json::to_string(capped)?)
            };
            let categories_pipe = encode_pipe_list_local(&merged.categories);
            let aliases_pipe = encode_pipe_list_local(&merged.aliases);

            stmt_insert_app.execute(params![
                merged.canonical_id,
                merged.app_kind.as_str(),
                display_name,
                name_norm,
                name_en_stored,
                merged.summary,
                summary_en_stored,
                merged.description_md,
                merged.developer_name,
                merged.homepage_url,
                merged.vcs_url,
                merged.bugtracker_url,
                merged.license_spdx,
                i64::from(merged.is_foss),
                merged.trust_tier.as_i64(),
                i64::from(merged.is_verified),
                merged.verify_method,
                merged.verify_detail,
                merged.source_mask,
                merged.installed_mask,
                i64::from(merged.has_update),
                i64::from(has_security_update),
                merged.icon_local_path,
                merged.icon_remote_url,
                merged.accent_color_hex,
                screenshots_json,
                categories_pipe,
                oars_rating_json,
                merged.popularity_score,
                merged.desktop_id,
                aliases_pipe,
                now_secs,
            ])?;
            let app_id = conn.last_insert_rowid();
            apps_count += 1;

            let mut distinct_sources = 0usize;
            let mut seen_anti_features: HashSet<String> = HashSet::new();
            let mut app_pkg_names: Vec<String> = Vec::new();
            let mut app_pkg_seen: HashSet<String> = HashSet::new();
            let mut app_bin_names: Vec<String> = Vec::new();
            let mut app_bin_seen: HashSet<String> = HashSet::new();

            for (src_idx, rc) in merged.sources.iter().enumerate() {
                let cand = &rc.candidate;
                let extra = candidate_extras.get(&candidate_extra_key(cand));
                let arch = extra
                    .map(|e| e.arch.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(std::env::consts::ARCH);
                let pkg_name = if cand.pkg_name.trim().is_empty() {
                    strip_desktop_suffix(&cand.raw_id).to_string()
                } else {
                    cand.pkg_name.clone()
                };
                let origin = if cand.origin.trim().is_empty() {
                    "unknown".to_string()
                } else {
                    cand.origin.clone()
                };

                let uniq_key = (
                    cand.source_kind.as_str().to_string(),
                    origin.clone(),
                    pkg_name.clone(),
                    arch.to_string(),
                    cand.scope.as_str().to_string(),
                    cand.branch.clone(),
                );
                if !inserted_packages.insert(uniq_key) {
                    continue;
                }

                let pkg_name_norm = normalize_search_key(&pkg_name);
                let pkg_summary = if cand.summary == merged.summary {
                    ""
                } else {
                    cand.summary.as_str()
                };
                let pkg_homepage = if cand.homepage_url == merged.homepage_url {
                    None
                } else {
                    cand.homepage_url.as_deref()
                };
                let pkg_license = if cand.license_spdx == merged.license_spdx {
                    None
                } else {
                    cand.license_spdx.as_deref()
                };

                stmt_insert_pkg.execute(params![
                    app_id,
                    cand.source_kind.as_str(),
                    origin,
                    pkg_name,
                    pkg_name_norm,
                    arch,
                    cand.scope.as_str(),
                    cand.branch,
                    cand.ref_string,
                    i64::from(cand.is_installed),
                    cand.installed_evr,
                    cand.available_evr,
                    i64::from(cand.has_update),
                    extra
                        .map(|e| e.install_reason.as_str())
                        .unwrap_or("unknown"),
                    extra.map(|e| e.download_bytes).unwrap_or(0),
                    extra.map(|e| e.install_bytes).unwrap_or(0),
                    pkg_license,
                    pkg_summary,
                    pkg_homepage,
                    extra.and_then(|e| e.source_rpm.as_deref()),
                    extra.and_then(|e| e.comps_group.as_deref()),
                    extra.and_then(|e| e.flatpak_runtime.as_deref()),
                    extra.and_then(|e| e.flatpak_eol.as_deref()),
                    extra.map(|e| e.build_time).unwrap_or(0),
                    extra.map(|e| e.install_time).unwrap_or(0),
                    None::<&str>,
                ])?;
                let package_id = conn.last_insert_rowid();
                pkgs_count += 1;
                distinct_sources += 1;

                if app_pkg_seen.insert(pkg_name.to_ascii_lowercase()) {
                    app_pkg_names.push(pkg_name.clone());
                }
                app_canon_by_pkg
                    .entry(pkg_name.to_ascii_lowercase())
                    .or_insert_with(|| merged.canonical_id.clone());

                // Insert binaries for this package (explicit full paths + candidate binary names).
                let mut inserted_bins_for_pkg: HashSet<String> = HashSet::new();
                if let Some(ex) = extra {
                    for (b_idx, (bname, bpath)) in ex.binary_entries.iter().enumerate() {
                        if !Path::new(bpath).is_file() {
                            continue;
                        }
                        if inserted_bins_for_pkg.insert(bname.clone()) {
                            let bnorm = normalize_search_key(bname);
                            let is_primary = b_idx == 0 || bname.eq_ignore_ascii_case(&pkg_name);
                            stmt_insert_bin.execute(params![
                                bname,
                                bnorm,
                                bpath,
                                package_id,
                                app_id,
                                i64::from(is_primary),
                            ])?;
                            bins_count += 1;
                            if app_bin_seen.insert(bname.to_ascii_lowercase()) {
                                app_bin_names.push(bname.clone());
                            }
                        }
                    }
                }
                if !matches!(cand.source_kind, SourceKind::Flatpak | SourceKind::Homebrew) {
                    for (b_idx, bname) in cand.binaries.iter().enumerate() {
                        let bclean = bname.trim();
                        if bclean.is_empty() {
                            continue;
                        }
                        let full_path = format!("/usr/bin/{bclean}");
                        if !Path::new(&full_path).is_file() {
                            continue;
                        }
                        if inserted_bins_for_pkg.insert(bclean.to_string()) {
                            let bnorm = normalize_search_key(bclean);
                            stmt_insert_bin.execute(params![
                                bclean,
                                bnorm,
                                full_path,
                                package_id,
                                app_id,
                                i64::from(b_idx == 0),
                            ])?;
                            bins_count += 1;
                            if app_bin_seen.insert(bclean.to_ascii_lowercase()) {
                                app_bin_names.push(bclean.to_string());
                            }
                        }
                    }
                }

                // Insert permissions for this package (normalized for SQLite CHECK constraints).
                if let Some(ex) = extra {
                    for perm in &ex.permissions {
                        let norm_perm = normalize_permission_for_db(perm);
                        stmt_insert_perm.execute(params![
                            app_id,
                            Some(package_id),
                            norm_perm.perm_category,
                            norm_perm.perm_target,
                            norm_perm.access_mode,
                            norm_perm.risk_tier,
                            i64::from(norm_perm.is_overridden),
                            norm_perm.source,
                        ])?;
                        perms_count += 1;
                    }

                    // Insert anti-features deduplicated per app.
                    for af in &ex.anti_features {
                        if seen_anti_features.insert(af.code.clone()) {
                            let norm_af = normalize_anti_feature_for_db(af);
                            stmt_insert_af.execute(params![
                                app_id,
                                Some(package_id),
                                norm_af.code,
                                norm_af.severity,
                                norm_af.evidence_url,
                                norm_af.detail,
                                now_secs,
                            ])?;
                            af_count += 1;
                        }
                    }
                }

                // Record unsandboxed host indicator for primary RPM package if no permissions recorded.
                if src_idx == merged.primary_source_index
                    && cand.source_kind == SourceKind::Rpm
                    && extra.is_none_or(|e| e.permissions.is_empty())
                {
                    stmt_insert_perm.execute(params![
                        app_id,
                        Some(package_id),
                        "host",
                        "unsandboxed",
                        "allow",
                        "host",
                        0i64,
                        "rpm_unsandboxed",
                    ])?;
                    perms_count += 1;
                }
            }

            // Directly populate compact `search_docs` and `search_short_docs` for this merged app.
            // Use `" "` (0 FTS5 tokens, non-empty) when `bin_text` or `pkg_text` needs no extra
            // tokens so `CatalogBuilder::finish()` skips redundant correlated-subquery backfills.
            let name_text = if !name_en_stored.is_empty() {
                format!("{display_name} {name_en_stored}")
            } else {
                display_name.clone()
            };
            let summary_text = if !summary_en_stored.is_empty() {
                format!("{} {summary_en_stored}", merged.summary)
            } else {
                merged.summary.clone()
            };
            let bin_text = if app_bin_names.is_empty() {
                " ".to_string()
            } else {
                app_bin_names.join(" ")
            };
            let distinct_pkgs: Vec<&str> = app_pkg_names
                .iter()
                .map(String::as_str)
                .filter(|p| !p.eq_ignore_ascii_case(&display_name))
                .collect();
            let pkg_text = if distinct_pkgs.is_empty() {
                " ".to_string()
            } else {
                distinct_pkgs.join(" ")
            };
            let keywords_text = merged.keywords.join(" | ");
            let categories_text = merged.categories.join(" ");
            let desc_text: String = merged
                .description_md
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(600)
                .collect();

            stmt_insert_sdoc.execute(params![
                app_id,
                name_text,
                bin_text,
                pkg_text,
                summary_text,
                keywords_text,
                categories_text,
                desc_text,
            ])?;

            let ident_text = if matches!(merged.app_kind, AppKind::Library | AppKind::Runtime) {
                String::new()
            } else {
                build_compact_ident_text(
                    &display_name,
                    name_en_stored,
                    &app_bin_names,
                    &app_pkg_names,
                    &merged.aliases,
                )
            };
            stmt_insert_short.execute(params![app_id, ident_text])?;

            let primary_source = format!(
                "{}:{}",
                primary_cand.source_kind.as_str(),
                primary_cand.origin
            );
            app_cards_by_canon.insert(
                merged.canonical_id.to_ascii_lowercase(),
                HomeCardMeta {
                    card: HomeCardDto {
                        app_id,
                        canonical_id: merged.canonical_id.clone(),
                        app_kind: merged.app_kind,
                        display_name,
                        summary: merged.summary.clone(),
                        icon_local_path: merged.icon_local_path.clone(),
                        icon_remote_url: merged.icon_remote_url.clone(),
                        accent_color_hex: merged.accent_color_hex.clone(),
                        trust_tier: merged.trust_tier,
                        is_verified: merged.is_verified,
                        is_foss: merged.is_foss,
                        primary_source,
                        source_count: distinct_sources.max(1),
                        installed: merged.installed_mask != 0,
                        categories: merged.categories.clone(),
                    },
                    categories: merged.categories.clone(),
                    popularity_score: merged.popularity_score,
                    is_featured: primary_extra.is_some_and(|e| e.is_featured),
                },
            );
        }

        // E2: Insert remaining unclaimed standalone RPMs from Stage B (if live RPM stream ran).
        for (pkg_lc, rpm_info) in rpm_index.drain() {
            if claimed_rpms.contains(&pkg_lc) {
                continue;
            }
            let canonical_id = format!("rpm:{}", rpm_info.primary.name);
            if !inserted_canonical_ids.insert(canonical_id.clone()) {
                continue;
            }

            let kind = classify_standalone_rpm_kind(&rpm_info.primary);
            let origin = effective_rpm_origin(&rpm_info.primary);
            let repo_desc = repo_descriptors.get(&origin.to_ascii_lowercase());
            let cves = pkg_security_cves
                .get(&pkg_lc)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let has_sec_upd = !cves.is_empty() && rpm_info.has_update;

            let trust = assess_rpm_trust(
                &origin,
                rpm_info.primary.license.as_deref(),
                kind,
                repo_desc,
                has_sec_upd,
                cves,
            );

            let bit = source_bit_for(SourceKind::Rpm, &origin);
            let installed_mask = if rpm_info.is_installed { bit } else { 0 };
            let is_verified = trust.provenance == TrustTier::Tier1OfficialOrVerifiedFoss;
            let pop_score = match kind {
                AppKind::CliTool => {
                    let mut s = 22.0;
                    if rpm_info.is_installed {
                        s += 6.0;
                    }
                    s
                }
                AppKind::Font => 12.0,
                _ => 4.0,
            };

            let name_norm = normalize_search_key(&rpm_info.primary.name);
            let categories_pipe = rpm_categories_pipe_for_kind(kind);

            // Lossless slimming for bulk standalone RPMs:
            // - `name_en` = '' & `summary_en` = '' (identical to `display_name` / `summary`)
            // - `aliases_pipe` = '' (no duplicate copy of `pkg.name`)
            // - `verify_method` / `verify_detail` = NULL (only Flathub uses flathub_verify_*;
            //   RPM verification is already encoded by `is_verified = 1`, `trust_tier = 1`, and `origin`)
            stmt_insert_app.execute(params![
                canonical_id,
                kind.as_str(),
                rpm_info.primary.name,
                name_norm,
                "",
                rpm_info.primary.summary,
                "",
                None::<&str>,
                None::<&str>,
                rpm_info.primary.url,
                None::<&str>,
                None::<&str>,
                rpm_info.primary.license,
                i64::from(trust.is_foss),
                trust.provenance.as_i64(),
                i64::from(is_verified),
                None::<&str>,
                None::<&str>,
                bit,
                installed_mask,
                i64::from(rpm_info.has_update),
                i64::from(has_sec_upd),
                None::<&str>,
                None::<&str>,
                None::<&str>,
                None::<&str>,
                categories_pipe,
                None::<&str>,
                pop_score,
                None::<&str>,
                "",
                now_secs,
            ])?;
            let app_id = conn.last_insert_rowid();
            apps_count += 1;

            let mut unique_bins: Vec<String> = Vec::new();
            let uniq_key = (
                SourceKind::Rpm.as_str().to_string(),
                origin.clone(),
                rpm_info.primary.name.clone(),
                rpm_info.primary.arch.clone(),
                InstallScope::System.as_str().to_string(),
                String::new(),
            );
            if inserted_packages.insert(uniq_key) {
                let comps_group = pkg_to_comps_group.get(&pkg_lc).map(String::as_str);

                // Avoid duplicating `apps.summary`, `apps.homepage_url`, `apps.license_spdx`,
                // unused `source_rpm`, redundant RPM `ref_string`, and bulky `provenance_json`
                // across 65k+ raw RPMs (all readers fall back cleanly to `apps.*`).
                stmt_insert_pkg.execute(params![
                    app_id,
                    SourceKind::Rpm.as_str(),
                    origin,
                    rpm_info.primary.name,
                    name_norm,
                    rpm_info.primary.arch,
                    InstallScope::System.as_str(),
                    "",
                    "",
                    i64::from(rpm_info.is_installed),
                    rpm_info.installed_evr,
                    rpm_info.available_evr,
                    i64::from(rpm_info.has_update),
                    rpm_info.primary.reason,
                    rpm_info.primary.download_size as i64,
                    rpm_info.primary.install_size as i64,
                    None::<&str>,
                    "",
                    None::<&str>,
                    None::<&str>,
                    comps_group,
                    None::<&str>,
                    None::<&str>,
                    rpm_info.primary.build_time,
                    rpm_info.primary.install_time,
                    None::<&str>,
                ])?;
                let package_id = conn.last_insert_rowid();
                pkgs_count += 1;

                let mut seen_bins = HashSet::new();
                for (b_idx, (bname, bpath)) in rpm_info
                    .primary
                    .binary_names
                    .iter()
                    .zip(rpm_info.primary.binary_paths.iter())
                    .enumerate()
                {
                    if !Path::new(bpath).is_file() {
                        continue;
                    }
                    if seen_bins.insert(bname.clone()) {
                        let bnorm = normalize_search_key(bname);
                        let is_primary =
                            b_idx == 0 || bname.eq_ignore_ascii_case(&rpm_info.primary.name);
                        stmt_insert_bin.execute(params![
                            bname,
                            bnorm,
                            bpath,
                            package_id,
                            app_id,
                            i64::from(is_primary),
                        ])?;
                        bins_count += 1;
                        unique_bins.push(bname.clone());
                    }
                }

                for af in &trust.anti_features {
                    let norm_af = normalize_anti_feature_for_db(af);
                    stmt_insert_af.execute(params![
                        app_id,
                        Some(package_id),
                        norm_af.code,
                        norm_af.severity,
                        norm_af.evidence_url,
                        norm_af.detail,
                        now_secs,
                    ])?;
                    af_count += 1;
                }
            }

            // Compact `search_docs` & `search_short_docs` for standalone RPMs:
            // - `pkg_text = " "` (0 FTS5 tokens, non-empty so `finish()` skips backfill) because
            //   `name_text` already holds the exact RPM package name at higher BM25 weight (12 vs 8).
            // - `Library` RPMs stay searchable by name in Stage 1 B-tree & Stage 2 `fts_main`
            //   (and full summary stays in `apps.summary`) without bloating `fts_main` summary
            //   prefixes or `fts_short_tri` trigrams across `-devel`/library packages.
            // - `CliTool` / `Font` RPMs keep compact `display_name + distinct binaries` in
            //   `search_short_docs` (no repeated `pkg_name`, no `rpm:` prefix, no aliases) and
            //   single-copy `summary` in `search_docs` (`desc_text` & `keywords_text` empty).
            if kind == AppKind::Library {
                stmt_insert_sdoc.execute(params![
                    app_id,
                    rpm_info.primary.name,
                    " ",
                    " ",
                    "",
                    "",
                    "",
                    "",
                ])?;
                stmt_insert_short.execute(params![app_id, ""])?;
            } else {
                let bin_text = if unique_bins.is_empty() {
                    " ".to_string()
                } else {
                    unique_bins.join(" ")
                };
                stmt_insert_sdoc.execute(params![
                    app_id,
                    rpm_info.primary.name,
                    bin_text,
                    " ",
                    rpm_info.primary.summary,
                    "",
                    "",
                    "",
                ])?;
                let ident_text =
                    build_compact_ident_text(&rpm_info.primary.name, "", &unique_bins, &[], &[]);
                stmt_insert_short.execute(params![app_id, ident_text])?;
            }
        }

        // Expression index eliminating full table scans on `WHERE LOWER(canonical_id) = ?1` in
        // `SearchEngine::stage1_btree_seek` (cuts Stage 1 search latency from ~4.2 ms to <0.05 ms!).
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_apps_canonical_id_lower ON apps(LOWER(canonical_id));",
        )?;
    }

    // E3: Insert Stage B security/bugfix advisories.
    if let Some(ref rpm_data) = rpm_stream_data {
        for adv in &rpm_data.advisories {
            let norm_adv = normalize_advisory_for_db(adv);
            builder.insert_advisory(&norm_adv)?;
        }
    }

    // E4: Persist `sync_state` rows & `meta` keys for future <15 ms zero-wake pre-flight checks.
    let source_counts_map: HashMap<String, usize> =
        loaded_appstream.source_counts.into_iter().collect();
    for src in &appstream_sources {
        let (mtime_ns, file_size, blake3_hex) = match &src.fingerprint {
            Some(fp) => (fp.mtime_ns, fp.file_size as i64, fp.blake3_hex.clone()),
            None => (0, 0, String::new()),
        };
        let item_count = *source_counts_map.get(&src.source_id).unwrap_or(&0) as i64;
        builder.insert_sync_state(&SyncStateRecord {
            source_id: src.source_id.clone(),
            source_kind: "appstream".to_string(),
            path_or_uri: src.xml_path.display().to_string(),
            mtime_ns,
            file_size,
            blake3_hex,
            etag: None,
            locale_tag: locale_tag.clone(),
            item_count,
            last_synced_at: now_secs,
            status: "ok".to_string(),
            error_msg: None,
        })?;
    }

    builder.insert_sync_state(&SyncStateRecord {
        source_id: "data:overlays".to_string(),
        source_kind: "overlay".to_string(),
        path_or_uri: curated.source_label.clone(),
        mtime_ns: 0,
        file_size: 0,
        blake3_hex: curated.fingerprint_hex.clone(),
        etag: None,
        locale_tag: locale_tag.clone(),
        item_count: (curated.cli_overlay.len() + curated.id_equivalences.len()) as i64,
        last_synced_at: now_secs,
        status: "ok".to_string(),
        error_msg: None,
    })?;

    builder.insert_sync_state(&SyncStateRecord {
        source_id: "flatpak:installed".to_string(),
        source_kind: "flatpak".to_string(),
        path_or_uri: flatpak_backend.paths().system_root.display().to_string(),
        mtime_ns: 0,
        file_size: 0,
        blake3_hex: flatpak_footprint,
        etag: None,
        locale_tag: locale_tag.clone(),
        item_count: flatpak_refs.len() as i64,
        last_synced_at: now_secs,
        status: "ok".to_string(),
        error_msg: None,
    })?;

    if let Some((mtime_ns, size)) = rpmdb_stat {
        builder.insert_sync_state(&SyncStateRecord {
            source_id: "rpm:rpmdb".to_string(),
            source_kind: "rpmdb".to_string(),
            path_or_uri: format!("{RPMDB_DIR}/rpmdb.sqlite"),
            mtime_ns,
            file_size: size as i64,
            blake3_hex: String::new(),
            etag: None,
            locale_tag: locale_tag.clone(),
            item_count: summary.rpm_installed_count as i64,
            last_synced_at: now_secs,
            status: "ok".to_string(),
            error_msg: None,
        })?;
    }
    if let Some((mtime_ns, size)) = rpmdb_wal_stat {
        builder.insert_sync_state(&SyncStateRecord {
            source_id: "rpm:rpmdb-wal".to_string(),
            source_kind: "rpmdb".to_string(),
            path_or_uri: format!("{RPMDB_DIR}/rpmdb.sqlite-wal"),
            mtime_ns,
            file_size: size as i64,
            blake3_hex: String::new(),
            etag: None,
            locale_tag: locale_tag.clone(),
            item_count: 0,
            last_synced_at: now_secs,
            status: "ok".to_string(),
            error_msg: None,
        })?;
    }
    if let Some((count, total_size, ref blake3_hex)) = repomd_fp {
        builder.insert_sync_state(&SyncStateRecord {
            source_id: "rpm:repomd".to_string(),
            source_kind: "repomd".to_string(),
            path_or_uri: "/var/cache/libdnf5".to_string(),
            mtime_ns: 0,
            file_size: total_size as i64,
            blake3_hex: blake3_hex.clone(),
            etag: None,
            locale_tag: locale_tag.clone(),
            item_count: count as i64,
            last_synced_at: now_secs,
            status: "ok".to_string(),
            error_msg: None,
        })?;
    }

    builder.set_meta("locale_tag", &locale_tag)?;
    builder.set_meta("skip_rpm", if config.skip_rpm { "true" } else { "false" })?;
    builder.set_meta("engine_version", CATALOG_ENGINE_VERSION)?;
    builder.set_meta("last_sync_at", &now_secs.to_string())?;
    builder.set_meta("host_mode", host_mode_str(host_mode))?;
    if guard_decision.allow_remote_refresh {
        builder.set_meta("last_remote_sync_at", &now_secs.to_string())?;
    } else if let Some(prev_ts) = last_remote_sync_at {
        builder.set_meta("last_remote_sync_at", &prev_ts.to_string())?;
    }

    // E5 + Stage F (Part 1): Materialize all 7 `home_cache` sections & resolve/precache Frame-1 local icons.
    let mut home_sections = build_home_cache_sections(
        &curated.curated_tabs,
        &app_cards_by_canon,
        &app_canon_by_pkg,
        &curated.id_equivalences,
    );

    let t_stage_f_media = Instant::now();
    let local_resolver = Arc::new(LocalIconResolver::system());
    // Fill missing local icon paths across home_cache cards via LocalIconResolver.
    for cards in home_sections.values_mut() {
        for card in cards.iter_mut() {
            let needs_icon = card
                .icon_local_path
                .as_deref()
                .is_none_or(|p| !Path::new(p).is_file());
            if needs_icon {
                let origin_hint = card.primary_source.split(':').nth(1);
                if let Some(found) = local_resolver.resolve(&card.canonical_id, origin_hint, 2) {
                    card.icon_local_path = Some(found.display().to_string());
                }
            }
        }
    }

    // Optional Frame-1 local icon WebP precaching into `$XDG_CACHE_HOME/boreal/media/`.
    if config.precache_icons {
        let mut unique_cards: Vec<HomeCardDto> = Vec::new();
        let mut seen_ids = HashSet::new();
        for cards in home_sections.values() {
            for c in cards {
                if seen_ids.insert(c.canonical_id.clone()) {
                    let mut cloned = c.clone();
                    // Never trigger remote HTTP icon fetches during local-only / offline / metered runs!
                    if !guard_decision.allow_remote_refresh || config.local_only {
                        cloned.icon_remote_url = None;
                    }
                    unique_cards.push(cloned);
                }
            }
        }

        if !unique_cards.is_empty()
            && let Ok(disk_cache) = DiskMediaCache::open(DiskCacheConfig::from_paths(&config.paths))
        {
            let pipeline_cfg = MediaPipelineConfig {
                initial_metered: !guard_decision.allow_remote_refresh,
                ..MediaPipelineConfig::default()
            };
            if let Ok(pipeline) = MediaPipeline::new(
                Arc::new(disk_cache),
                Arc::new(DecodedImageCache::default()),
                Arc::clone(&local_resolver),
                pipeline_cfg,
            ) {
                let cancel = CancellationToken::new();
                let report = pipeline.precache_home_icons(&unique_cards, 2, cancel).await;
                summary.icons_precached = report.already_cached + report.newly_transcoded;
                for cards in home_sections.values_mut() {
                    for card in cards.iter_mut() {
                        if let Some(webp) = report.webp_paths.get(&card.canonical_id) {
                            card.icon_local_path = Some(webp.display().to_string());
                        }
                    }
                }
            }
        }
    }
    let stage_f_media_ms = t_stage_f_media.elapsed().as_millis() as u64;

    // Persist materialized `home_cache` rows under active locale (and `"C"` fallback if different).
    for (section_key, cards) in &home_sections {
        summary
            .home_cache_sections
            .insert(section_key.clone(), cards.len());
        for (rank, card) in cards.iter().enumerate() {
            builder.insert_home_card(section_key, &locale_tag, rank as i64, card, now_secs)?;
            if locale_tag != "C" {
                builder.insert_home_card(section_key, "C", rank as i64, card, now_secs)?;
            }
        }
    }

    builder.connection_mut().execute_batch("COMMIT")?;

    // Finalize FTS5 rebuild/optimize, foreign_key_check, ANALYZE, WAL checkpoint, atomic symlink swap & GC!
    let swap_report = builder
        .finish()
        .context("Stage E: CatalogBuilder::finish atomic generation swap failed")?;

    summary.generation = swap_report.generation;
    summary.db_size_bytes = fs::metadata(&swap_report.db_path)
        .map(|m| m.len())
        .unwrap_or(0);
    summary.db_path = Some(swap_report.db_path);
    summary.gc_removed_generations = swap_report.gc_removed_generations;
    summary.apps_inserted = apps_count;
    summary.packages_inserted = pkgs_count;
    summary.binaries_inserted = bins_count;
    summary.permissions_inserted = perms_count;
    summary.anti_features_inserted = af_count;
    summary.timings.stage_e_db_build_ms = t_stage_e
        .elapsed()
        .as_millis()
        .saturating_sub(stage_f_media_ms as u128) as u64;

    // ------------------------------------------------------------------------
    // Stage F (Part 2) — Notify Running `boreald` via Session D-Bus
    // ------------------------------------------------------------------------
    let t_notify = Instant::now();
    if config.notify_daemon {
        summary.daemon_notified = notify_running_boreald(summary.generation).await;
    }
    summary.timings.stage_f_media_notify_ms =
        stage_f_media_ms + t_notify.elapsed().as_millis() as u64;
    summary.timings.total_ms = t_total.elapsed().as_millis() as u64;

    info!(
        generation = summary.generation,
        apps = summary.apps_inserted,
        packages = summary.packages_inserted,
        binaries = summary.binaries_inserted,
        db_bytes = summary.db_size_bytes,
        total_ms = summary.timings.total_ms,
        "completed boreal-sync atomic catalog swap"
    );

    Ok(summary)
}

/// Emit `NotifyCatalogUpdated(gen)` to `dev.boreal.Store1` ONLY if `boreald` is ALREADY running
/// (checks `NameHasOwner` first so we never wake an idle exited daemon!).
async fn notify_running_boreald(generation: u64) -> bool {
    let fut = async {
        let Ok(conn) = zbus::Connection::session().await else {
            return false;
        };
        let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
            return false;
        };
        let Ok(bus_name) = zbus::names::BusName::try_from(SESSION_BUS_NAME) else {
            return false;
        };
        let Ok(has_owner) = dbus.name_has_owner(bus_name).await else {
            return false;
        };
        if !has_owner {
            return false;
        }
        let Ok(proxy) = zbus::Proxy::new(
            &conn,
            SESSION_BUS_NAME,
            SESSION_BUS_PATH,
            "dev.boreal.Store1.Catalog",
        )
        .await
        else {
            return false;
        };
        proxy
            .call::<_, _, ()>("NotifyCatalogUpdated", &(generation,))
            .await
            .is_ok()
    };

    tokio::time::timeout(Duration::from_secs(2), fut)
        .await
        .unwrap_or(false)
}

// ============================================================================
// Pre-Flight Zero-Wake Fingerprinting Helpers
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn is_catalog_unchanged(
    prev_db: &CatalogDb,
    config: &SyncConfig,
    locale_tag: &str,
    data_fp_hex: &str,
    current_appstream: &[CatalogSource],
    flatpak_footprint: &str,
    rpmdb_stat: &Option<(i64, u64)>,
    rpmdb_wal_stat: &Option<(i64, u64)>,
    repomd_fp: Option<&(usize, u64, String)>,
    guard_decision: &SyncGuardDecision,
) -> bool {
    if guard_decision.deferral_expired_24h && guard_decision.allow_remote_refresh {
        return false;
    }

    if prev_db.get_meta("engine_version").ok().flatten().as_deref() != Some(CATALOG_ENGINE_VERSION)
    {
        return false;
    }

    if prev_db.get_meta("locale_tag").ok().flatten().as_deref() != Some(locale_tag) {
        return false;
    }
    let want_skip_rpm = if config.skip_rpm { "true" } else { "false" };
    if prev_db.get_meta("skip_rpm").ok().flatten().as_deref() != Some(want_skip_rpm) {
        return false;
    }

    let Ok(prev_states) = prev_db.list_sync_states() else {
        return false;
    };
    let state_map: HashMap<&str, &SyncStateRecord> = prev_states
        .iter()
        .map(|s| (s.source_id.as_str(), s))
        .collect();

    // 1. Curated overlays fingerprint
    match state_map.get("data:overlays") {
        Some(prev) if prev.blake3_hex == data_fp_hex => {}
        _ => return false,
    }

    // 2. Flatpak installed tree & overrides stat footprint
    match state_map.get("flatpak:installed") {
        Some(prev) if prev.blake3_hex == flatpak_footprint => {}
        _ => return false,
    }

    // 3. AppStream XML sources (stat first, BLAKE3 tie-break on mtime touch)
    let prev_appstream_count = prev_states
        .iter()
        .filter(|s| s.source_kind == "appstream")
        .count();
    if prev_appstream_count != current_appstream.len() {
        return false;
    }
    for src in current_appstream {
        let Some(prev) = state_map.get(src.source_id.as_str()) else {
            return false;
        };
        if prev.status != "ok" || prev.path_or_uri != src.xml_path.display().to_string() {
            return false;
        }
        match quick_stat_changed(&src.xml_path, prev.mtime_ns, prev.file_size as u64) {
            Ok(false) => {}
            Ok(true) => {
                // Verify content hash in case only mtime changed without content changes.
                match fingerprint_file(&src.xml_path) {
                    Ok(fp) if fp.blake3_hex == prev.blake3_hex => {}
                    _ => return false,
                }
            }
            Err(_) => return false,
        }
    }

    // 4. Live RPMDB & repomd.xml checks (when RPM sync is enabled)
    if !config.skip_rpm {
        if let Some((mtime, size)) = rpmdb_stat {
            match state_map.get("rpm:rpmdb") {
                Some(prev) if prev.mtime_ns == *mtime && prev.file_size == *size as i64 => {}
                _ => return false,
            }
        }
        if let Some((mtime, size)) = rpmdb_wal_stat {
            match state_map.get("rpm:rpmdb-wal") {
                Some(prev) if prev.mtime_ns == *mtime && prev.file_size == *size as i64 => {}
                _ => return false,
            }
        }
        if let Some((count, total_size, hash_hex)) = repomd_fp {
            match state_map.get("rpm:repomd") {
                Some(prev)
                    if prev.item_count == *count as i64
                        && prev.file_size == *total_size as i64
                        && prev.blake3_hex == *hash_hex => {}
                _ => return false,
            }
        }
    }

    true
}

fn compute_data_overlay_fingerprint(paths: &BorealPaths, data_dir: Option<&Path>) -> String {
    let mut hasher = blake3::Hasher::new();
    if let Some(dir) = data_dir {
        for rel in [
            "cli-overlay.json",
            "cli-overlay.json.zst",
            "id-equivalences.json",
        ] {
            let p = dir.join(rel);
            if p.is_file() {
                hash_file_into(&mut hasher, &p);
            }
        }
        let curated = dir.join("curated.d");
        if let Ok(rd) = fs::read_dir(&curated) {
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            files.sort();
            for f in files {
                if f.is_file() {
                    hash_file_into(&mut hasher, &f);
                }
            }
        }
    } else {
        hasher.update(FALLBACK_CLI_OVERLAY_JSON.as_bytes());
        hasher.update(FALLBACK_ID_EQUIVALENCES_JSON.as_bytes());
        for (_, body) in FALLBACK_CURATED_TABS_YAML {
            hasher.update(body.as_bytes());
        }
    }
    let user_toml = paths.config_dir.join("cli-overlay.toml");
    if user_toml.is_file() {
        hash_file_into(&mut hasher, &user_toml);
    }
    hasher.finalize().to_hex().to_string()
}

fn stat_file_meta(path: &Path) -> Option<(i64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    Some((mtime_ns, meta.len()))
}

fn fingerprint_repomd_files(libdnf5_cache_dir: &Path) -> (usize, u64, String) {
    let mut paths = Vec::new();
    if let Ok(rd) = fs::read_dir(libdnf5_cache_dir) {
        for entry in rd.flatten() {
            let repomd = entry.path().join("repodata/repomd.xml");
            if repomd.is_file() {
                paths.push(repomd);
            }
        }
    }
    paths.sort();

    let mut hasher = blake3::Hasher::new();
    let mut total_size = 0u64;
    for p in &paths {
        if let Ok(bytes) = fs::read(p) {
            total_size = total_size.saturating_add(bytes.len() as u64);
            hasher.update(p.to_string_lossy().as_bytes());
            hasher.update(&bytes);
        }
    }
    (
        paths.len(),
        total_size,
        hasher.finalize().to_hex().to_string(),
    )
}

fn stat_flatpak_footprint(fp_paths: &FlatpakPaths) -> String {
    let mut hasher = blake3::Hasher::new();
    for root in [&fp_paths.system_root, &fp_paths.user_root] {
        for sub in ["app", "runtime", "overrides", "repo/config"] {
            let p = root.join(sub);
            if let Some((mtime, size)) = stat_file_meta(&p) {
                hasher.update(p.to_string_lossy().as_bytes());
                hasher.update(&mtime.to_le_bytes());
                hasher.update(&size.to_le_bytes());
            }
            if sub == "overrides"
                && let Ok(rd) = fs::read_dir(&p)
            {
                let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                files.sort();
                for f in files {
                    if let Some((m, s)) = stat_file_meta(&f) {
                        hasher.update(f.to_string_lossy().as_bytes());
                        hasher.update(&m.to_le_bytes());
                        hasher.update(&s.to_le_bytes());
                    }
                }
            }
        }
    }
    hasher.finalize().to_hex().to_string()
}

// ============================================================================
// Stage B — Single-Session Ephemeral DNF5 Streaming
// ============================================================================

struct LiveRpmStageData {
    available: Vec<StreamedRpmPackage>,
    installed: Vec<StreamedRpmPackage>,
    upgrades: Vec<StreamedRpmPackage>,
    groups: Vec<CompsGroup>,
    advisories: Vec<AdvisoryRecord>,
}

struct NonBlockingPipe(OwnedFd);

impl AsRawFd for NonBlockingPipe {
    fn as_raw_fd(&self) -> std::os::unix::io::RawFd {
        self.0.as_raw_fd()
    }
}

/// Open ONE ephemeral `Dnf5Backend` session (`close_session()` guaranteed!) and stream
/// available latest RPMs (`with_src: false`, `latest-limit: 1`), installed RPMs, upgrades,
/// comps groups, and security/bugfix advisories.
async fn fetch_live_rpm_stage_b() -> Result<LiveRpmStageData> {
    let dnf5 = Dnf5Backend::new();
    dnf5.with_session(OpenSessionOptions::default(), |session| async move {
        let full_attrs: Vec<String> = vec![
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
        ];

        let upgrade_attrs: Vec<String> = vec![
            "name".into(),
            "epoch".into(),
            "version".into(),
            "release".into(),
            "evr".into(),
            "arch".into(),
            "repo_id".into(),
            "download_size".into(),
            "install_size".into(),
            "summary".into(),
        ];

        let native_arches = [std::env::consts::ARCH, "noarch"];

        let available = stream_rpm_list_fd_on_session(
            &session,
            "available",
            Some(1),
            Some(&native_arches),
            &full_attrs,
            Duration::from_secs(45),
        )
        .await
        .context("Rpm.list_fd(scope=available) failed")?;

        let installed = stream_rpm_list_fd_on_session(
            &session,
            "installed",
            None,
            None,
            &full_attrs,
            Duration::from_secs(30),
        )
        .await
        .context("Rpm.list_fd(scope=installed) failed")?;

        let upgrades = stream_rpm_list_fd_on_session(
            &session,
            "upgrades",
            Some(1),
            None,
            &upgrade_attrs,
            Duration::from_secs(20),
        )
        .await
        .unwrap_or_else(|err| {
            warn!(error = %err, "Rpm.list_fd(scope=upgrades) failed; continuing");
            Vec::new()
        });

        let groups = fetch_comps_groups_on_session(&session)
            .await
            .unwrap_or_else(|err| {
                warn!(error = %err, "comps.Group.list failed; continuing");
                Vec::new()
            });

        let advisories = fetch_advisories_on_session(&session, "available")
            .await
            .unwrap_or_else(|err| {
                warn!(error = %err, "Advisory.list failed; continuing");
                Vec::new()
            });

        Ok(LiveRpmStageData {
            available,
            installed,
            upgrades,
            groups,
            advisories,
        })
    })
    .await
}

async fn stream_rpm_list_fd_on_session(
    session: &DnfSessionHandle,
    scope: &str,
    latest_limit: Option<i32>,
    arch_filter: Option<&[&str]>,
    package_attrs: &[String],
    stall_timeout: Duration,
) -> Result<Vec<StreamedRpmPackage>> {
    let rpm_proxy = zbus::Proxy::new(
        session.connection(),
        DNF5_BUS_NAME,
        session.path().as_ref(),
        DNF5_IFACE_RPM,
    )
    .await?;

    // 1. Pre-subscribe to `write_to_fd_finished` BEFORE calling `Rpm.list_fd`!
    let mut finished_stream = rpm_proxy.receive_signal("write_to_fd_finished").await?;

    // 2. Non-blocking CLOEXEC pipe with 1 MiB kernel buffer.
    let (read_fd, write_fd) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)
        .context("pipe_with(NONBLOCK | CLOEXEC) failed")?;
    let _ = fcntl_setpipe_size(&read_fd, 1024 * 1024);

    // 3. Spawn async NDJSON reader BEFORE passing `write_fd` to `dnf5daemon`.
    let reader_task = tokio::spawn(async move { drain_ndjson_pipe(read_fd, stall_timeout).await });

    // 4. Call `Rpm.list_fd` enforcing `with_src: false`, optional `latest-limit: 1`, and optional `arch`.
    let mut dbus_opts: HashMap<&str, Value<'_>> = HashMap::new();
    dbus_opts.insert("scope", Value::from(scope));
    dbus_opts.insert("with_src", Value::from(false));
    if let Some(limit) = latest_limit {
        dbus_opts.insert("latest-limit", Value::from(limit));
    }
    if let Some(arches) = arch_filter {
        let arch_vec: Vec<String> = arches.iter().map(|a| (*a).to_string()).collect();
        dbus_opts.insert("arch", Value::from(arch_vec));
    }
    dbus_opts.insert("package_attrs", Value::from(package_attrs.to_vec()));

    let transfer_res: zbus::Result<String> = rpm_proxy
        .call("list_fd", &(dbus_opts, Fd::from(&write_fd)))
        .await;

    // 5. Immediately close our local write FD so EOF propagates cleanly.
    drop(write_fd);

    let transfer_id = transfer_res.context("org.rpm.dnf.v0.rpm.Rpm.list_fd call failed")?;

    // 6. Join reader EOF + matching `write_to_fd_finished` signal.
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
                "write_to_fd_finished stream closed before transfer {transfer_id}"
            ))
        })
        .await
        .map_err(|_| anyhow!("timed out waiting for write_to_fd_finished ({transfer_id})"))?
    };

    let (reader_res, signal_res) = tokio::join!(reader_task, finished_fut);
    let packages = reader_res.context("Rpm.list_fd reader task panicked")??;
    let (success, error_msg) = signal_res?;
    if !success {
        return Err(anyhow!(
            "Rpm.list_fd transfer {transfer_id} failed: {error_msg}"
        ));
    }
    Ok(packages)
}

async fn drain_ndjson_pipe(
    read_fd: OwnedFd,
    stall_timeout: Duration,
) -> Result<Vec<StreamedRpmPackage>> {
    // SAFETY: `NonBlockingPipe(read_fd)` exclusively owns the pipe read FD for the AsyncFd lifetime.
    let async_fd = unsafe {
        AsyncFd::register_with_interest(NonBlockingPipe(read_fd), tokio::io::Interest::READABLE)
    }
    .map_err(|e| anyhow!("AsyncFd registration failed for Rpm.list_fd pipe: {e}"))?;

    let mut packages = Vec::new();
    let mut line_buf = Vec::<u8>::with_capacity(64 * 1024);
    let mut chunk = vec![0u8; 64 * 1024];

    loop {
        let mut guard = tokio::time::timeout(stall_timeout, async_fd.readable())
            .await
            .map_err(|_| anyhow!("Rpm.list_fd pipe stalled for >{}s", stall_timeout.as_secs()))?
            .context("AsyncFd::readable failed on Rpm.list_fd pipe")?;

        match guard.try_io(|inner| {
            rustix::io::read(&inner.get_ref().0, &mut chunk)
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
        }) {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                line_buf.extend_from_slice(&chunk[..n]);
                let mut start = 0usize;
                while let Some(rel) = line_buf[start..].iter().position(|&b| b == b'\n') {
                    let end = start + rel;
                    if let Ok(line) = std::str::from_utf8(&line_buf[start..end]) {
                        let trimmed = line.trim();
                        if !trimmed.is_empty()
                            && let Some(pkg) = parse_streamed_rpm_json(trimmed)
                        {
                            packages.push(pkg);
                        }
                    }
                    start = end + 1;
                }
                if start > 0 {
                    line_buf.drain(..start);
                }
            }
            Ok(Err(err)) => return Err(err).context("read failed on Rpm.list_fd pipe"),
            Err(_would_block) => continue,
        }
    }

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

async fn fetch_comps_groups_on_session(session: &DnfSessionHandle) -> Result<Vec<CompsGroup>> {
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
        let group_id = dbus_get_str(&g, "groupid").unwrap_or_default();
        if group_id.is_empty() {
            continue;
        }
        groups.push(CompsGroup {
            group_id,
            name: dbus_get_str(&g, "name").unwrap_or_default(),
            description: dbus_get_str(&g, "description").unwrap_or_default(),
            installed: dbus_get_bool(&g, "installed").unwrap_or(false),
            uservisible: dbus_get_bool(&g, "uservisible").unwrap_or(true),
            packages: dbus_get_str_list(&g, "packages"),
        });
    }
    Ok(groups)
}

async fn fetch_advisories_on_session(
    session: &DnfSessionHandle,
    availability: &str,
) -> Result<Vec<AdvisoryRecord>> {
    let proxy = zbus::Proxy::new(
        session.connection(),
        DNF5_BUS_NAME,
        session.path().as_ref(),
        DNF5_IFACE_ADVISORY,
    )
    .await?;

    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
    opts.insert("availability", Value::from(availability));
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
        let advisory_id = dbus_get_str(&adv, "name")
            .or_else(|| dbus_get_str(&adv, "advisoryid"))
            .unwrap_or_default();
        if advisory_id.is_empty() {
            continue;
        }
        let advisory_type = dbus_get_str(&adv, "type")
            .unwrap_or_else(|| "bugfix".to_string())
            .to_ascii_lowercase();
        let severity = dbus_get_str(&adv, "severity")
            .unwrap_or_else(|| "none".to_string())
            .to_ascii_lowercase();
        let title = dbus_get_str(&adv, "title").unwrap_or_default();
        let description = dbus_get_str(&adv, "description").unwrap_or_default();
        let issued_at = dbus_get_i64(&adv, "buildtime").unwrap_or(0);
        let (cve_ids, bz_ids, bodhi_url) = parse_advisory_refs(adv.get("references"));
        let packages = parse_advisory_colls(adv.get("collections"));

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
}

// ============================================================================
// Stage D — Merging, RPM Enrichment & 4-Pillar Trust Assessment
// ============================================================================

type PkgUniqueKey = (String, String, String, String, String, String);

struct RpmMergedInfo {
    primary: StreamedRpmPackage,
    is_installed: bool,
    installed_evr: Option<String>,
    available_evr: Option<String>,
    has_update: bool,
}

fn build_rpm_index(rpm_data: Option<&LiveRpmStageData>) -> HashMap<String, RpmMergedInfo> {
    let mut map: HashMap<String, RpmMergedInfo> = HashMap::new();
    let Some(data) = rpm_data else {
        return map;
    };

    let native_arch = std::env::consts::ARCH;

    let arch_rank = |arch: &str| -> u8 {
        if arch == native_arch {
            0
        } else if arch == "noarch" {
            1
        } else {
            2
        }
    };

    for pkg in &data.available {
        if pkg.arch == "src"
            || pkg.name.ends_with("-debuginfo")
            || pkg.name.ends_with("-debugsource")
            || (!pkg.is_installed
                && pkg.binary_names.is_empty()
                && pkg.name.starts_with("rust-")
                && pkg.name.contains('+')
                && pkg.name.ends_with("-devel"))
        {
            continue;
        }
        let key = pkg.name.to_ascii_lowercase();
        let evr = format_rpm_evr(pkg);
        let replace = match map.get(&key) {
            None => true,
            Some(existing) => arch_rank(&pkg.arch) < arch_rank(&existing.primary.arch),
        };
        if replace {
            map.insert(
                key,
                RpmMergedInfo {
                    primary: pkg.clone(),
                    is_installed: pkg.is_installed,
                    installed_evr: pkg.is_installed.then(|| evr.clone()),
                    available_evr: Some(evr),
                    has_update: false,
                },
            );
        }
    }

    for pkg in &data.installed {
        let key = pkg.name.to_ascii_lowercase();
        let evr = format_rpm_evr(pkg);
        if let Some(entry) = map.get_mut(&key) {
            entry.is_installed = true;
            entry.installed_evr = Some(evr);
            entry.primary.is_installed = true;
            entry.primary.install_time = pkg.install_time;
            if entry.primary.binary_paths.is_empty() && !pkg.binary_paths.is_empty() {
                entry.primary.binary_paths = pkg.binary_paths.clone();
                entry.primary.binary_names = pkg.binary_names.clone();
            }
            if entry.primary.from_repo_id.is_none() {
                entry.primary.from_repo_id = pkg.from_repo_id.clone();
            }
            if pkg.reason != "unknown" {
                entry.primary.reason = pkg.reason.clone();
            }
        } else {
            map.insert(
                key,
                RpmMergedInfo {
                    primary: pkg.clone(),
                    is_installed: true,
                    installed_evr: Some(evr),
                    available_evr: None,
                    has_update: false,
                },
            );
        }
    }

    for upg in &data.upgrades {
        let key = upg.name.to_ascii_lowercase();
        let evr = format_rpm_evr(upg);
        if let Some(entry) = map.get_mut(&key) {
            entry.has_update = true;
            entry.available_evr = Some(evr);
            if upg.download_size > 0 {
                entry.primary.download_size = upg.download_size;
            }
            if upg.install_size > 0 {
                entry.primary.install_size = upg.install_size;
            }
        }
    }

    map
}

fn format_rpm_evr(pkg: &StreamedRpmPackage) -> String {
    if !pkg.evr.is_empty() {
        pkg.evr.clone()
    } else if !pkg.epoch.is_empty() && pkg.epoch != "0" {
        format!("{}:{}-{}", pkg.epoch, pkg.version, pkg.release)
    } else if !pkg.release.is_empty() {
        format!("{}-{}", pkg.version, pkg.release)
    } else {
        pkg.version.clone()
    }
}

/// Origin assigned to curated CLI overlay entries with no backing installed RPM.
const CLI_OVERLAY_ORIGIN: &str = "cli-overlay";
/// Non-Fedora origin fallback for a real RPM whose repository id is unknown/blank.
const UNKNOWN_RPM_ORIGIN: &str = "local";

fn effective_rpm_origin(pkg: &StreamedRpmPackage) -> String {
    if pkg.is_installed
        && let Some(ref from) = pkg.from_repo_id
        && !from.is_empty()
    {
        return from.trim_start_matches('@').to_string();
    }
    let clean = pkg.repo_id.trim_start_matches('@');
    if clean.is_empty() {
        UNKNOWN_RPM_ORIGIN.to_string()
    } else {
        clean.to_string()
    }
}

fn overlay_rpm_origin(rpm_info: Option<&RpmMergedInfo>) -> String {
    match rpm_info {
        Some(ri) => effective_rpm_origin(&ri.primary),
        None => CLI_OVERLAY_ORIGIN.to_string(),
    }
}

struct CandidateExtra {
    name_en: String,
    summary_en: String,
    arch: String,
    install_reason: String,
    download_bytes: i64,
    install_bytes: i64,
    source_rpm: Option<String>,
    comps_group: Option<String>,
    flatpak_runtime: Option<String>,
    flatpak_eol: Option<String>,
    build_time: i64,
    install_time: i64,
    oars_rating_json: Option<String>,
    binary_entries: Vec<(String, String)>,
    permissions: Vec<PermissionEntry>,
    anti_features: Vec<AntiFeature>,
    has_security_update: bool,
    is_featured: bool,
}

fn candidate_extra_key(c: &SourceCandidate) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        c.source_kind.as_str(),
        c.origin.to_ascii_lowercase(),
        c.raw_id.to_ascii_lowercase(),
        c.pkg_name.to_ascii_lowercase(),
        c.scope.as_str(),
        c.branch
    )
}

#[allow(clippy::too_many_arguments)]
fn build_candidate_from_appstream(
    comp: &AppStreamComponent,
    icon_dirs: &[PathBuf],
    rpm_index: &HashMap<String, RpmMergedInfo>,
    repo_descriptors: &HashMap<String, RepoDescriptor>,
    pkg_to_comps_group: &HashMap<String, String>,
    pkg_security_cves: &HashMap<String, Vec<String>>,
    fp_installed_by_id: &HashMap<String, Vec<&InstalledFlatpakRef>>,
    flatpak_perms: &HashMap<String, EffectivePermissions>,
    flatpak_remote_perms: &HashMap<(String, String), Vec<PermissionEntry>>,
    flatpak_updates: &HashMap<(String, InstallScope), UpdateItem>,
    flatpak_paths: &FlatpakPaths,
    claimed_rpms: &mut HashSet<String>,
    matched_installed_flatpaks: &mut HashSet<(String, InstallScope)>,
) -> (SourceCandidate, CandidateExtra) {
    let canon = comp.canonical_id().to_string();
    let icon_local_path = comp
        .resolve_best_icon_path(icon_dirs)
        .map(|p| p.display().to_string());
    let icon_remote_url = comp.best_remote_icon_url().map(str::to_string);
    let accent_color_hex = comp.accent_color_hex();
    let oars_rating_json = comp
        .content_rating
        .as_ref()
        .and_then(|r| serde_json::to_string(r).ok());

    let latest_version = comp.releases.first().map(|r| r.version.clone());
    let mut binaries = comp.provides.binaries.clone();
    let mut binary_entries: Vec<(String, String)> = Vec::new();

    if comp.source_kind == SourceKind::Flatpak {
        let (branch, ref_string, mut flatpak_runtime) = match &comp.bundle {
            Some(b) => {
                let br = b
                    .ref_string
                    .split('/')
                    .nth(3)
                    .unwrap_or("stable")
                    .to_string();
                (br, b.ref_string.clone(), b.runtime.clone())
            }
            None => (
                "stable".to_string(),
                format!(
                    "app/{}/{}/stable",
                    canon,
                    boreal_appstream::native_flatpak_arch()
                ),
                None,
            ),
        };
        let flatpak_app_id = comp
            .bundle
            .as_ref()
            .and_then(|b| b.ref_string.split('/').nth(1))
            .filter(|id| !id.is_empty())
            .unwrap_or(&canon);

        // Match against live installed Flatpak refs
        let installed_ref = fp_installed_by_id
            .get(&flatpak_app_id.to_ascii_lowercase())
            .or_else(|| fp_installed_by_id.get(&canon.to_ascii_lowercase()))
            .and_then(|list| {
                list.iter()
                    .find(|r| r.scope == comp.scope && r.origin.eq_ignore_ascii_case(&comp.origin))
                    .or_else(|| {
                        list.iter()
                            .find(|r| r.origin.eq_ignore_ascii_case(&comp.origin))
                    })
                    .or_else(|| list.iter().find(|r| r.scope == comp.scope))
                    .copied()
            });

        let mut is_installed = false;
        let mut installed_evr = None;
        let mut install_bytes = 0i64;
        let mut flatpak_eol = None;
        let mut eff_perms: Vec<PermissionEntry> = Vec::new();
        let mut actual_scope = comp.scope;
        let mut actual_branch = branch;

        if let Some(ir) = installed_ref {
            is_installed = true;
            actual_scope = ir.scope;
            actual_branch = ir.branch.clone();
            installed_evr = latest_version
                .clone()
                .or_else(|| Some(ir.commit.chars().take(12).collect()));
            install_bytes = ir.install_bytes as i64;
            if ir.runtime.is_some() {
                flatpak_runtime = ir.runtime.clone();
            }
            flatpak_eol = ir.eol.clone();
            matched_installed_flatpaks.insert((ir.app_id.to_ascii_lowercase(), ir.scope));
            if let Some(ep) = flatpak_perms.get(&ir.app_id) {
                eff_perms = ep.entries.clone();
            }
            binary_entries = installed_flatpak_binary_entries(flatpak_paths, ir, &binaries);
        }
        if eff_perms.is_empty()
            && !is_installed
            && let Some(remote) = flatpak_remote_perms
                .get(&(
                    comp.origin.to_ascii_lowercase(),
                    flatpak_app_id.to_ascii_lowercase(),
                ))
                .or_else(|| {
                    flatpak_remote_perms
                        .get(&(comp.origin.to_ascii_lowercase(), canon.to_ascii_lowercase()))
                })
        {
            eff_perms = remote.clone();
        }

        let upd = flatpak_updates.get(&(canon.to_ascii_lowercase(), actual_scope));
        let has_update = is_installed && upd.is_some();
        let available_evr = upd
            .map(|u| u.available_evr.clone())
            .or_else(|| latest_version.clone());

        let tags = comp.flatpak_tags();
        let has_proprietary_tag = tags.iter().any(|t| t.eq_ignore_ascii_case("proprietary"));
        let flathub_verified = comp.is_flathub_verified();
        let verify_method = comp.flathub_verification_method().map(str::to_string);
        let verify_detail = comp
            .flathub_verification_website()
            .or_else(|| comp.flathub_verification_login_name())
            .map(str::to_string);

        let trust = assess_trust(&TrustInput {
            source_kind: SourceKind::Flatpak,
            app_kind: comp.kind,
            provenance: ProvenanceInput {
                source_kind: Some(SourceKind::Flatpak),
                origin: &comp.origin,
                license_spdx: comp.project_license.as_deref(),
                is_gpg_signed: true,
                signed_by_fedora_key: comp.origin.eq_ignore_ascii_case("fedora"),
                flathub_verified,
                flathub_verify_method: verify_method.as_deref(),
                flathub_verify_detail: verify_detail.as_deref(),
                has_build_log_url: comp.flathub_build_log_url().is_some(),
                has_public_manifest: comp.flathub_manifest().is_some(),
                flathub_direct_upload: comp.flathub_direct_upload(),
                has_proprietary_tag,
                has_closed_extra_data: false,
                is_fedora_third_party_vendor: false,
                has_cosign_or_gh_attestation: false,
                is_community_gpg_repo: false,
            },
            static_perms: &eff_perms,
            portals: &[],
            anti_features: AntiFeatureInput {
                source_kind: Some(SourceKind::Flatpak),
                license_spdx: comp.project_license.as_deref(),
                flatpak_eol: flatpak_eol.as_deref(),
                has_security_update: false,
                cve_ids: &[],
                stale_months: None,
                has_proprietary_tag,
                has_closed_extra_data: false,
                flathub_direct_upload: comp.flathub_direct_upload(),
                has_public_manifest: comp.flathub_manifest().is_some(),
                has_build_log_url: comp.flathub_build_log_url().is_some(),
                overlay_anti_features: &[],
            },
            wayland: WaylandFitInput {
                app_kind: Some(comp.kind),
                static_perms: &eff_perms,
                is_electron: false,
                has_ozone_wayland_env: false,
                toolkit_hint: None,
            },
            has_root_install_scripts: false,
        });

        let is_verified = flathub_verified
            || (comp.origin.eq_ignore_ascii_case("fedora")
                && trust.provenance == TrustTier::Tier1OfficialOrVerifiedFoss);
        let pop = compute_appstream_popularity(comp, trust.provenance, is_installed);

        let cand = SourceCandidate {
            raw_id: comp.id.clone(),
            pkg_name: canon.clone(),
            source_kind: SourceKind::Flatpak,
            origin: comp.origin.clone(),
            scope: actual_scope,
            branch: actual_branch,
            ref_string,
            app_kind: comp.kind,
            display_name: comp.name.clone(),
            summary: comp.summary.clone(),
            description_md: comp.description_md.clone(),
            developer_name: comp.developer_name.clone(),
            homepage_url: comp.urls.homepage.clone(),
            vcs_url: comp.urls.vcs_browser.clone(),
            bugtracker_url: comp.urls.bugtracker.clone(),
            license_spdx: comp.project_license.clone(),
            is_foss: trust.is_foss,
            trust_tier: trust.provenance,
            is_verified,
            verify_method: verify_method.or_else(|| {
                comp.origin
                    .eq_ignore_ascii_case("fedora")
                    .then(|| "fedora_oci".to_string())
            }),
            verify_detail: verify_detail.or_else(|| {
                comp.origin
                    .eq_ignore_ascii_case("fedora")
                    .then(|| "registry.fedoraproject.org".to_string())
            }),
            is_installed,
            installed_evr,
            available_evr,
            has_update,
            icon_local_path,
            icon_remote_url,
            accent_color_hex,
            screenshots: comp.screenshots.clone(),
            categories: comp.categories.clone(),
            keywords: comp.keywords.clone(),
            desktop_id: comp.desktop_id().map(str::to_string),
            replaces: comp.replaces.clone(),
            provides_ids: comp.provides.ids.clone(),
            binaries,
            popularity_score: pop,
        };

        let extra = CandidateExtra {
            name_en: comp.name_en.clone(),
            summary_en: comp.summary_en.clone(),
            arch: boreal_appstream::native_flatpak_arch().to_string(),
            install_reason: if is_installed {
                "user".to_string()
            } else {
                "unknown".to_string()
            },
            download_bytes: 0,
            install_bytes,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime,
            flatpak_eol,
            build_time: comp.releases.first().and_then(|r| r.timestamp).unwrap_or(0),
            install_time: 0,
            oars_rating_json,
            binary_entries,
            permissions: eff_perms,
            anti_features: trust.anti_features,
            has_security_update: false,
            is_featured: comp.is_featured(),
        };

        return (cand, extra);
    }

    // RPM AppStream component
    let pkg_name = comp
        .pkgnames
        .first()
        .cloned()
        .unwrap_or_else(|| canon.clone());
    for p in &comp.pkgnames {
        claimed_rpms.insert(p.to_ascii_lowercase());
    }
    binary_entries = binaries
        .iter()
        .map(|b| (b.clone(), format!("/usr/bin/{b}")))
        .filter(|(_, path)| Path::new(path).is_file())
        .collect();
    let pkg_lc = pkg_name.to_ascii_lowercase();
    let rpm_info = rpm_index.get(&pkg_lc);

    let origin = rpm_info
        .map(|ri| effective_rpm_origin(&ri.primary))
        .unwrap_or_else(|| comp.origin.clone());
    let repo_desc = repo_descriptors.get(&origin.to_ascii_lowercase());

    let (
        is_installed,
        installed_evr,
        available_evr,
        has_update,
        download_bytes,
        install_bytes,
        arch,
        source_rpm,
        install_reason,
        build_time,
        install_time,
        ref_string,
        license_spdx,
    ) = if let Some(ri) = rpm_info {
        for (bname, bpath) in ri
            .primary
            .binary_names
            .iter()
            .zip(ri.primary.binary_paths.iter())
        {
            if !binaries.contains(bname) {
                binaries.push(bname.clone());
                if Path::new(bpath).is_file() {
                    binary_entries.push((bname.clone(), bpath.clone()));
                }
            }
        }
        (
            ri.is_installed,
            ri.installed_evr.clone(),
            ri.available_evr.clone().or_else(|| latest_version.clone()),
            ri.has_update,
            ri.primary.download_size as i64,
            ri.primary.install_size as i64,
            ri.primary.arch.clone(),
            ri.primary.source_rpm.clone(),
            ri.primary.reason.clone(),
            ri.primary.build_time,
            ri.primary.install_time,
            format!(
                "{}-{}.{}",
                ri.primary.name,
                format_rpm_evr(&ri.primary),
                ri.primary.arch
            ),
            comp.project_license
                .clone()
                .or_else(|| ri.primary.license.clone()),
        )
    } else {
        (
            false,
            None,
            latest_version.clone(),
            false,
            0,
            0,
            std::env::consts::ARCH.to_string(),
            None,
            "unknown".to_string(),
            comp.releases.first().and_then(|r| r.timestamp).unwrap_or(0),
            0,
            pkg_name.clone(),
            comp.project_license.clone(),
        )
    };

    let cves = pkg_security_cves
        .get(&pkg_lc)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_security_update = !cves.is_empty() && has_update;
    let trust = assess_rpm_trust(
        &origin,
        license_spdx.as_deref(),
        comp.kind,
        repo_desc,
        has_security_update,
        cves,
    );
    let is_verified = trust.provenance == TrustTier::Tier1OfficialOrVerifiedFoss;
    let pop = compute_appstream_popularity(comp, trust.provenance, is_installed);

    let cand = SourceCandidate {
        raw_id: comp.id.clone(),
        pkg_name: pkg_name.clone(),
        source_kind: SourceKind::Rpm,
        origin: origin.clone(),
        scope: InstallScope::System,
        branch: String::new(),
        ref_string,
        app_kind: comp.kind,
        display_name: comp.name.clone(),
        summary: comp.summary.clone(),
        description_md: comp.description_md.clone(),
        developer_name: comp.developer_name.clone(),
        homepage_url: comp
            .urls
            .homepage
            .clone()
            .or_else(|| rpm_info.and_then(|r| r.primary.url.clone())),
        vcs_url: comp.urls.vcs_browser.clone(),
        bugtracker_url: comp.urls.bugtracker.clone(),
        license_spdx: license_spdx.clone(),
        is_foss: trust.is_foss,
        trust_tier: trust.provenance,
        is_verified,
        verify_method: is_verified.then(|| "fedora_koji_gpg".to_string()),
        verify_detail: is_verified.then(|| origin.clone()),
        is_installed,
        installed_evr,
        available_evr,
        has_update,
        icon_local_path,
        icon_remote_url,
        accent_color_hex,
        screenshots: comp.screenshots.clone(),
        categories: comp.categories.clone(),
        keywords: comp.keywords.clone(),
        desktop_id: comp.desktop_id().map(str::to_string),
        replaces: comp.replaces.clone(),
        provides_ids: comp.provides.ids.clone(),
        binaries,
        popularity_score: pop,
    };

    let extra = CandidateExtra {
        name_en: comp.name_en.clone(),
        summary_en: comp.summary_en.clone(),
        arch,
        install_reason,
        download_bytes,
        install_bytes,
        source_rpm,
        comps_group: pkg_to_comps_group.get(&pkg_lc).cloned(),
        flatpak_runtime: None,
        flatpak_eol: None,
        build_time,
        install_time,
        oars_rating_json,
        binary_entries,
        permissions: Vec::new(),
        anti_features: trust.anti_features,
        has_security_update,
        is_featured: comp.is_featured(),
    };

    (cand, extra)
}

fn build_candidate_from_orphan_flatpak(
    ir: &InstalledFlatpakRef,
    eff: Option<&EffectivePermissions>,
    upd: Option<&UpdateItem>,
    flatpak_paths: &FlatpakPaths,
) -> (SourceCandidate, CandidateExtra) {
    let perms = eff.map(|e| e.entries.clone()).unwrap_or_default();
    let binary_entries = installed_flatpak_binary_entries(flatpak_paths, ir, &[]);
    let trust = assess_trust(&TrustInput {
        source_kind: SourceKind::Flatpak,
        app_kind: AppKind::Desktop,
        provenance: ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: &ir.origin,
            license_spdx: None,
            is_gpg_signed: true,
            signed_by_fedora_key: ir.origin.eq_ignore_ascii_case("fedora"),
            flathub_verified: false,
            has_public_manifest: ir.origin.eq_ignore_ascii_case("flathub"),
            ..Default::default()
        },
        static_perms: &perms,
        portals: &[],
        anti_features: AntiFeatureInput {
            source_kind: Some(SourceKind::Flatpak),
            flatpak_eol: ir.eol.as_deref(),
            ..Default::default()
        },
        wayland: WaylandFitInput {
            app_kind: Some(AppKind::Desktop),
            static_perms: &perms,
            ..Default::default()
        },
        has_root_install_scripts: false,
    });

    let display_name = ir
        .app_id
        .rsplit('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&ir.app_id)
        .to_string();
    let installed_evr = Some(ir.commit.chars().take(12).collect());
    let cand = SourceCandidate {
        raw_id: ir.app_id.clone(),
        pkg_name: ir.app_id.clone(),
        source_kind: SourceKind::Flatpak,
        origin: ir.origin.clone(),
        scope: ir.scope,
        branch: ir.branch.clone(),
        ref_string: format!("app/{}/{}/{}", ir.app_id, ir.arch, ir.branch),
        app_kind: AppKind::Desktop,
        display_name: display_name.clone(),
        summary: format!("Installed Flatpak application ({})", ir.origin),
        is_foss: true,
        trust_tier: trust.provenance,
        is_verified: trust.provenance == TrustTier::Tier1OfficialOrVerifiedFoss,
        is_installed: true,
        installed_evr,
        available_evr: upd.map(|u| u.available_evr.clone()),
        has_update: upd.is_some(),
        popularity_score: 35.0,
        ..Default::default()
    };

    let extra = CandidateExtra {
        name_en: display_name,
        summary_en: cand.summary.clone(),
        arch: ir.arch.clone(),
        install_reason: "user".to_string(),
        download_bytes: 0,
        install_bytes: ir.install_bytes as i64,
        source_rpm: None,
        comps_group: None,
        flatpak_runtime: ir.runtime.clone(),
        flatpak_eol: ir.eol.clone(),
        build_time: 0,
        install_time: 0,
        oars_rating_json: None,
        binary_entries,
        permissions: perms,
        anti_features: trust.anti_features,
        has_security_update: false,
        is_featured: false,
    };

    (cand, extra)
}

fn build_candidate_from_cli_overlay(
    entry: &CliOverlayEntry,
    rpm_info: Option<&RpmMergedInfo>,
    linked_appstream_id: Option<&str>,
    repo_descriptors: &HashMap<String, RepoDescriptor>,
    pkg_to_comps_group: &HashMap<String, String>,
    pkg_security_cves: &HashMap<String, Vec<String>>,
) -> (SourceCandidate, CandidateExtra) {
    let mut binaries = entry.binaries.clone();
    let mut binary_entries: Vec<(String, String)> = binaries
        .iter()
        .map(|b| (b.clone(), format!("/usr/bin/{b}")))
        .filter(|(_, path)| Path::new(path).is_file())
        .collect();

    if let Some(ri) = rpm_info {
        for (bname, bpath) in ri
            .primary
            .binary_names
            .iter()
            .zip(ri.primary.binary_paths.iter())
        {
            if !binaries.contains(bname) {
                binaries.push(bname.clone());
                if Path::new(bpath).is_file() {
                    binary_entries.push((bname.clone(), bpath.clone()));
                }
            }
        }
    }

    let origin = overlay_rpm_origin(rpm_info);
    let repo_desc = repo_descriptors.get(&origin.to_ascii_lowercase());
    let license_spdx = rpm_info
        .and_then(|ri| ri.primary.license.clone())
        .filter(|l| !l.trim().is_empty())
        .or_else(|| Some("MIT".to_string()));
    let rpm_lc = entry.rpm.to_ascii_lowercase();
    let cves = pkg_security_cves
        .get(&rpm_lc)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_update = rpm_info.is_some_and(|ri| ri.has_update);
    let has_security_update = !cves.is_empty() && has_update;

    let trust = assess_rpm_trust(
        &origin,
        license_spdx.as_deref().or(Some("MIT")),
        AppKind::CliCurated,
        repo_desc,
        has_security_update,
        cves,
    );
    let is_verified = trust.provenance == TrustTier::Tier1OfficialOrVerifiedFoss;

    let description_md = entry
        .example
        .as_deref()
        .map(|ex| format!("{}\n\nExample:\n```sh\n{ex}\n```", entry.summary));

    let mut keywords = entry.tags.clone();
    for b in &binaries {
        if !keywords.contains(b) {
            keywords.push(b.clone());
        }
    }

    let pop_score = match entry.pop_tier {
        1 => 92.0,
        2 => 78.0,
        3 => 62.0,
        4 => 48.0,
        _ => 40.0,
    };

    let raw_id = linked_appstream_id
        .map(str::to_string)
        .unwrap_or_else(|| entry.rpm.clone());
    let is_installed = rpm_info.is_some_and(|ri| ri.is_installed)
        || entry
            .binaries
            .iter()
            .any(|b| Path::new("/usr/bin").join(b).is_file());

    let cand = SourceCandidate {
        raw_id,
        pkg_name: entry.rpm.clone(),
        source_kind: SourceKind::Rpm,
        origin: origin.clone(),
        scope: InstallScope::System,
        branch: String::new(),
        ref_string: rpm_info
            .map(|ri| {
                format!(
                    "{}-{}.{}",
                    ri.primary.name,
                    format_rpm_evr(&ri.primary),
                    ri.primary.arch
                )
            })
            .unwrap_or_else(|| entry.rpm.clone()),
        app_kind: AppKind::CliCurated,
        display_name: entry.name.clone(),
        summary: entry.summary.clone(),
        description_md,
        developer_name: None,
        homepage_url: entry
            .homepage
            .clone()
            .or_else(|| rpm_info.and_then(|ri| ri.primary.url.clone())),
        vcs_url: None,
        bugtracker_url: None,
        license_spdx,
        is_foss: trust.is_foss,
        trust_tier: trust.provenance,
        is_verified,
        verify_method: is_verified.then(|| "fedora_koji_gpg".to_string()),
        verify_detail: is_verified.then(|| origin.clone()),
        is_installed,
        installed_evr: rpm_info.and_then(|ri| ri.installed_evr.clone()),
        available_evr: rpm_info.and_then(|ri| ri.available_evr.clone()),
        has_update,
        icon_local_path: None,
        icon_remote_url: None,
        accent_color_hex: None,
        screenshots: Vec::new(),
        categories: entry.categories.clone(),
        keywords,
        desktop_id: None,
        replaces: Vec::new(),
        provides_ids: Vec::new(),
        binaries,
        popularity_score: pop_score,
    };

    let extra = CandidateExtra {
        name_en: entry.name.clone(),
        summary_en: entry.summary.clone(),
        arch: rpm_info
            .map(|ri| ri.primary.arch.clone())
            .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        install_reason: rpm_info
            .map(|ri| ri.primary.reason.clone())
            .unwrap_or_else(|| if is_installed { "user" } else { "unknown" }.to_string()),
        download_bytes: rpm_info
            .map(|ri| ri.primary.download_size as i64)
            .unwrap_or(0),
        install_bytes: rpm_info
            .map(|ri| ri.primary.install_size as i64)
            .unwrap_or(0),
        source_rpm: rpm_info.and_then(|ri| ri.primary.source_rpm.clone()),
        comps_group: pkg_to_comps_group.get(&rpm_lc).cloned(),
        flatpak_runtime: None,
        flatpak_eol: None,
        build_time: rpm_info.map(|ri| ri.primary.build_time).unwrap_or(0),
        install_time: rpm_info.map(|ri| ri.primary.install_time).unwrap_or(0),
        oars_rating_json: None,
        binary_entries,
        permissions: Vec::new(),
        anti_features: trust.anti_features,
        has_security_update,
        is_featured: entry.pop_tier == 1,
    };

    (cand, extra)
}

fn build_homebrew_cli_candidate(
    entry: &CliOverlayEntry,
    formula: &str,
    linked_appstream_id: Option<&str>,
) -> (SourceCandidate, CandidateExtra) {
    let raw_id = linked_appstream_id
        .map(str::to_string)
        .unwrap_or_else(|| entry.rpm.clone());
    let cand = SourceCandidate {
        raw_id,
        pkg_name: formula.to_string(),
        source_kind: SourceKind::Homebrew,
        origin: "homebrew-core".to_string(),
        scope: InstallScope::User,
        branch: String::new(),
        ref_string: format!("brew:{formula}"),
        app_kind: AppKind::CliCurated,
        display_name: entry.name.clone(),
        summary: entry.summary.clone(),
        homepage_url: entry.homepage.clone(),
        license_spdx: Some("MIT".to_string()),
        is_foss: true,
        trust_tier: TrustTier::Tier3CommunityPackaged,
        is_verified: false,
        categories: entry.categories.clone(),
        keywords: entry.tags.clone(),
        binaries: entry.binaries.clone(),
        popularity_score: 50.0,
        ..Default::default()
    };

    let extra = CandidateExtra {
        name_en: entry.name.clone(),
        summary_en: entry.summary.clone(),
        arch: std::env::consts::ARCH.to_string(),
        install_reason: "unknown".to_string(),
        download_bytes: 0,
        install_bytes: 0,
        source_rpm: None,
        comps_group: None,
        flatpak_runtime: None,
        flatpak_eol: None,
        build_time: 0,
        install_time: 0,
        oars_rating_json: None,
        binary_entries: entry
            .binaries
            .iter()
            .map(|b| (b.clone(), format!("/home/linuxbrew/.linuxbrew/bin/{b}")))
            .filter(|(_, path)| Path::new(path).is_file())
            .collect(),
        permissions: Vec::new(),
        anti_features: Vec::new(),
        has_security_update: false,
        is_featured: false,
    };

    (cand, extra)
}

fn assess_rpm_trust(
    origin: &str,
    license_spdx: Option<&str>,
    app_kind: AppKind,
    repo_desc: Option<&RepoDescriptor>,
    has_security_update: bool,
    cve_ids: &[String],
) -> TrustAssessment {
    let origin_lc = origin.to_ascii_lowercase();
    let is_official = repo_desc
        .map(|r| r.is_official)
        .unwrap_or_else(|| is_fedora_official_rpm_origin(&origin_lc));
    let gpgcheck = repo_desc.and_then(|r| r.gpgcheck).unwrap_or(true);
    let is_community_gpg = !is_official
        && gpgcheck
        && !origin_lc.starts_with("copr:")
        && !origin_lc.contains("copr")
        && origin_lc != "local"
        && origin_lc != "@commandline"
        && (origin_lc.contains("rpmfusion") || origin_lc.contains("terra"));

    let mut assessment = assess_trust(&TrustInput {
        source_kind: SourceKind::Rpm,
        app_kind,
        provenance: ProvenanceInput {
            source_kind: Some(SourceKind::Rpm),
            origin,
            license_spdx,
            is_gpg_signed: gpgcheck,
            signed_by_fedora_key: is_official && gpgcheck,
            is_community_gpg_repo: is_community_gpg,
            ..Default::default()
        },
        static_perms: &[],
        portals: &[],
        anti_features: AntiFeatureInput {
            source_kind: Some(SourceKind::Rpm),
            license_spdx,
            has_security_update,
            cve_ids,
            ..Default::default()
        },
        wayland: WaylandFitInput {
            app_kind: Some(app_kind),
            ..Default::default()
        },
        has_root_install_scripts: true,
    });

    // Official Fedora repositories strictly ship Fedora-approved FOSS licenses, even when an RPM's
    // License tag uses legacy Callaway syntax (e.g. `GPLv2+`, `ASL 2.0`) not accepted by strict SPDX.
    if is_official
        && !assessment.is_foss
        && license_spdx.is_none_or(|l| !l.to_ascii_lowercase().contains("proprietary"))
    {
        assessment.is_foss = true;
        assessment
            .anti_features
            .retain(|af| af.code != "PROPRIETARY_LICENSE");
    }

    assessment
}

fn compute_appstream_popularity(
    comp: &AppStreamComponent,
    tier: TrustTier,
    is_installed: bool,
) -> f64 {
    let mut score = match comp.kind {
        AppKind::Desktop => 42.0,
        AppKind::Console | AppKind::CliCurated => 32.0,
        AppKind::Addon | AppKind::ShellExtension => 22.0,
        AppKind::Font | AppKind::Inputmethod => 18.0,
        _ => 12.0,
    };
    if comp.is_featured() {
        score += 24.0;
    }
    if comp.is_popular() {
        score += 14.0;
    }
    if tier == TrustTier::Tier1OfficialOrVerifiedFoss {
        score += 10.0;
    } else if tier == TrustTier::Tier2VerifiedUpstreamBinary {
        score += 5.0;
    }
    if !comp.screenshots.is_empty() {
        score += 5.0;
    }
    if is_installed {
        score += 4.0;
    }
    score
}

fn classify_standalone_rpm_kind(pkg: &StreamedRpmPackage) -> AppKind {
    let name = pkg.name.to_ascii_lowercase();
    if name.ends_with("-devel")
        || name.ends_with("-devel-doc")
        || name.ends_with("-debuginfo")
        || name.ends_with("-debugsource")
        || name.ends_with("-static")
        || name.ends_with("-libs")
        || name.ends_with("-doc")
        || name.ends_with("-docs")
        || name.ends_with("-javadoc")
        || name.ends_with("-help")
        || name.ends_with("-man")
        || name.ends_with("-common")
        || name.ends_with("-data")
        || name.ends_with("-filesystem")
        || name.ends_with("-srpm-macros")
        || name.ends_with("-selinux")
        || name.ends_with("-tests")
        || name.ends_with("-examples")
        || name.ends_with("-prof")
        || name.ends_with("-completion")
        || name.contains("-langpack-")
    {
        return AppKind::Library;
    }
    if name.ends_with("-fonts") || name.ends_with("-fonts-common") || name.starts_with("fonts-") {
        return AppKind::Font;
    }
    if !pkg.binary_names.is_empty() {
        return AppKind::CliTool;
    }
    if name.starts_with("lib")
        || name.starts_with("python-")
        || name.starts_with("python3-")
        || name.starts_with("perl-")
        || name.starts_with("rust-")
        || name.starts_with("golang-")
        || name.starts_with("rubygem-")
        || name.starts_with("nodejs-")
        || name.starts_with("texlive-")
        || name.starts_with("ghc")
        || name.starts_with("mingw32-")
        || name.starts_with("mingw64-")
        || name.starts_with("ocaml-")
        || name.starts_with("php-")
        || name.starts_with("r-")
        || name.starts_with("kf5-")
        || name.starts_with("kf6-")
        || name.starts_with("qt5-")
        || name.starts_with("qt6-")
        || name.starts_with("erlang-")
        || name.starts_with("gap-")
        || name.starts_with("langpacks-")
        || name.starts_with("hunspell-")
        || name.starts_with("hyphen-")
        || name.starts_with("mythes-")
        || name.starts_with("aspell-")
        || pkg.provides_shared_libs
    {
        return AppKind::Library;
    }
    AppKind::CliTool
}

fn rpm_categories_pipe_for_kind(kind: AppKind) -> &'static str {
    match kind {
        AppKind::CliTool => "|CLI|System|",
        AppKind::Font => "|Font|",
        AppKind::Library => "|Library|",
        _ => "",
    }
}

fn encode_pipe_list_local(items: &[String]) -> String {
    let cleaned: Vec<&str> = items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        String::new()
    } else {
        format!("|{}|", cleaned.join("|"))
    }
}

/// Build a compact, deduplicated `search_short_docs.ident_text` string for `fts_short_tri`
/// without repeating identical tokens across `display_name`, `name_en`, binaries, packages, or aliases.
fn build_compact_ident_text(
    display_name: &str,
    name_en: &str,
    binaries: &[String],
    pkg_names: &[String],
    aliases: &[String],
) -> String {
    let mut out = String::with_capacity(display_name.len() + 32);
    let mut seen: Vec<String> = Vec::with_capacity(6);
    let mut push_unique = |tok: &str| {
        let trimmed = tok.trim();
        if trimmed.is_empty() {
            return;
        }
        let lc = trimmed.to_ascii_lowercase();
        if seen.iter().any(|s| s == &lc) {
            return;
        }
        seen.push(lc);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    };

    push_unique(display_name);
    push_unique(name_en);
    for b in binaries {
        push_unique(b);
    }
    for p in pkg_names {
        push_unique(p);
    }
    for a in aliases {
        push_unique(a);
    }
    out
}

// ============================================================================
// Stage E — `home_cache` Section Materialization
// ============================================================================

struct HomeCardMeta {
    card: HomeCardDto,
    categories: Vec<String>,
    popularity_score: f64,
    is_featured: bool,
}

fn build_home_cache_sections(
    curated_tabs: &[CuratedTab],
    cards_by_canon: &HashMap<String, HomeCardMeta>,
    canon_by_pkg: &HashMap<String, String>,
    id_equivs: &IdEquivalenceMap,
) -> BTreeMap<String, Vec<HomeCardDto>> {
    let lookup = |raw_id: &str| -> Option<&HomeCardMeta> {
        let stripped = strip_desktop_suffix(raw_id.trim());
        let canon = id_equivs.canonical_for(stripped).unwrap_or(stripped);
        let key = canon.to_ascii_lowercase();
        if let Some(m) = cards_by_canon.get(&key) {
            return Some(m);
        }
        let raw_key = stripped.to_ascii_lowercase();
        if let Some(m) = cards_by_canon.get(&raw_key) {
            return Some(m);
        }
        if let Some(mapped_canon) = canon_by_pkg.get(&raw_key)
            && let Some(m) = cards_by_canon.get(&mapped_canon.to_ascii_lowercase())
        {
            return Some(m);
        }
        None
    };

    let collect_unique = |ids: &[String], max_items: usize| -> Vec<HomeCardDto> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if out.len() >= max_items {
                break;
            }
            if let Some(meta) = lookup(id)
                && seen.insert(meta.card.canonical_id.clone())
            {
                out.push(meta.card.clone());
            }
        }
        out
    };

    let tab_by_id = |id: &str| curated_tabs.iter().find(|t| t.id == id);

    // 1. `hero`: Hero apps from curated tabs, falling back to top verified Desktop apps.
    let mut hero_ids: Vec<String> = curated_tabs
        .iter()
        .filter_map(|t| t.hero.as_ref().map(|h| h.app_id.clone()))
        .collect();
    if hero_ids.is_empty() {
        hero_ids.push("org.mozilla.firefox".to_string());
    }
    let mut hero = collect_unique(&hero_ids, 6);
    fill_fallback_cards(&mut hero, cards_by_canon, 5, |m| {
        m.card.app_kind == AppKind::Desktop && m.card.is_verified
    });

    // 2. `featured`: Curated `featured` tab apps, falling back to featured/popular Desktop apps.
    let featured_ids: Vec<String> = tab_by_id("featured")
        .map(|t| {
            t.sections
                .iter()
                .flat_map(|s| s.apps.iter().cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut featured = collect_unique(&featured_ids, 18);
    fill_fallback_cards(&mut featured, cards_by_canon, 12, |m| {
        m.card.app_kind == AppKind::Desktop && (m.is_featured || m.card.is_verified)
    });

    // 3. `verified_picks`: Verified Tier-1 FOSS Desktop apps (`fedora-picks` tab + top verified).
    let picks_ids: Vec<String> = tab_by_id("fedora-picks")
        .map(|t| {
            t.sections
                .iter()
                .flat_map(|s| s.apps.iter().cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut verified_picks = collect_unique(&picks_ids, 18);
    fill_fallback_cards(&mut verified_picks, cards_by_canon, 12, |m| {
        m.card.app_kind == AppKind::Desktop
            && m.card.is_verified
            && m.card.is_foss
            && m.card.trust_tier == TrustTier::Tier1OfficialOrVerifiedFoss
    });

    // 4. `cli_essentials`: Curated CLI power pack + top `CliCurated` tools.
    let cli_ids: Vec<String> = tab_by_id("dev-systems")
        .and_then(|t| t.sections.iter().find(|s| s.id == "modern-cli-essentials"))
        .map(|s| s.cli_tools.clone())
        .unwrap_or_default();
    let mut cli_essentials = collect_unique(&cli_ids, 20);
    fill_fallback_cards(&mut cli_essentials, cards_by_canon, 16, |m| {
        matches!(m.card.app_kind, AppKind::CliCurated | AppKind::Console)
    });

    // 5. `creative`: Curated `creative` tab apps & CLI tools, falling back to Graphics/AudioVideo.
    let creative_ids: Vec<String> = tab_by_id("creative")
        .map(|t| {
            t.sections
                .iter()
                .flat_map(|s| s.apps.iter().chain(s.cli_tools.iter()).cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut creative = collect_unique(&creative_ids, 18);
    fill_fallback_cards(&mut creative, cards_by_canon, 12, |m| {
        m.categories.iter().any(|c| {
            c.eq_ignore_ascii_case("Graphics")
                || c.eq_ignore_ascii_case("AudioVideo")
                || c.eq_ignore_ascii_case("Photography")
        })
    });

    // 6. `dev_tools`: Curated `dev-systems` apps & CLI tools, falling back to Development category.
    let dev_ids: Vec<String> = tab_by_id("dev-systems")
        .map(|t| {
            t.sections
                .iter()
                .filter(|s| s.id != "modern-cli-essentials")
                .flat_map(|s| s.apps.iter().chain(s.cli_tools.iter()).cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut dev_tools = collect_unique(&dev_ids, 18);
    fill_fallback_cards(&mut dev_tools, cards_by_canon, 12, |m| {
        m.categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case("Development") || c.eq_ignore_ascii_case("IDE"))
    });

    // 7. `privacy`: Curated `privacy` tab apps & CLI tools, falling back to Security/Network FOSS.
    let privacy_ids: Vec<String> = tab_by_id("privacy")
        .map(|t| {
            t.sections
                .iter()
                .flat_map(|s| s.apps.iter().chain(s.cli_tools.iter()).cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut privacy = collect_unique(&privacy_ids, 18);
    fill_fallback_cards(&mut privacy, cards_by_canon, 12, |m| {
        m.card.is_foss
            && m.categories.iter().any(|c| {
                c.eq_ignore_ascii_case("Security")
                    || c.eq_ignore_ascii_case("Privacy")
                    || c.eq_ignore_ascii_case("Network")
            })
    });

    let mut sections = BTreeMap::new();
    sections.insert("hero".to_string(), hero);
    sections.insert("featured".to_string(), featured);
    sections.insert("verified_picks".to_string(), verified_picks);
    sections.insert("cli_essentials".to_string(), cli_essentials);
    sections.insert("creative".to_string(), creative);
    sections.insert("dev_tools".to_string(), dev_tools);
    sections.insert("privacy".to_string(), privacy);
    sections
}

fn fill_fallback_cards<F>(
    dest: &mut Vec<HomeCardDto>,
    pool: &HashMap<String, HomeCardMeta>,
    min_target: usize,
    predicate: F,
) where
    F: Fn(&HomeCardMeta) -> bool,
{
    if dest.len() >= min_target {
        return;
    }
    let mut seen: HashSet<String> = dest.iter().map(|c| c.canonical_id.clone()).collect();
    let mut candidates: Vec<&HomeCardMeta> = pool
        .values()
        .filter(|m| !seen.contains(&m.card.canonical_id) && predicate(m))
        .collect();
    candidates.sort_by(|a, b| {
        b.popularity_score
            .partial_cmp(&a.popularity_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.card.canonical_id.cmp(&b.card.canonical_id))
    });
    for c in candidates {
        if dest.len() >= min_target {
            break;
        }
        if seen.insert(c.card.canonical_id.clone()) {
            dest.push(c.card.clone());
        }
    }
}

// ============================================================================
// SQLite CHECK Constraint Normalizers & D-Bus Value Helpers
// ============================================================================

fn normalize_permission_for_db(perm: &PermissionEntry) -> PermissionEntry {
    let cat = if perm.perm_category.eq_ignore_ascii_case("shared") {
        "share".to_string()
    } else {
        perm.perm_category.clone()
    };
    let risk_tier = match perm.risk_tier.to_ascii_lowercase().as_str() {
        "safe" => "safe",
        "moderate" => "moderate",
        "elevated" => "elevated",
        "escape" => "escape",
        "host" => "host",
        _ => "moderate",
    }
    .to_string();
    let source = match perm.source.as_str() {
        "static_manifest" | "flatpak_override" | "portal_runtime" | "rpm_unsandboxed" => {
            perm.source.clone()
        }
        _ => "static_manifest".to_string(),
    };
    PermissionEntry {
        perm_category: cat,
        perm_target: perm.perm_target.clone(),
        access_mode: perm.access_mode.clone(),
        risk_tier,
        is_overridden: perm.is_overridden,
        source,
    }
}

fn normalize_anti_feature_for_db(af: &AntiFeature) -> AntiFeature {
    let severity = match af.severity.to_ascii_lowercase().as_str() {
        "high" | "critical" => "high",
        "warn" | "warning" | "moderate" => "warn",
        _ => "info",
    }
    .to_string();
    AntiFeature {
        code: af.code.clone(),
        severity,
        evidence_url: af.evidence_url.clone(),
        detail: af.detail.clone(),
    }
}

fn normalize_advisory_for_db(adv: &AdvisoryRecord) -> AdvisoryRecord {
    let advisory_type = match adv.advisory_type.to_ascii_lowercase().as_str() {
        "security" => "security",
        "bugfix" => "bugfix",
        "enhancement" => "enhancement",
        "newpackage" => "newpackage",
        _ => "bugfix",
    }
    .to_string();
    let severity = match adv.severity.to_ascii_lowercase().as_str() {
        "critical" => "critical",
        "important" | "high" => "important",
        "moderate" | "medium" => "moderate",
        "low" => "low",
        _ => "none",
    }
    .to_string();
    AdvisoryRecord {
        advisory_id: adv.advisory_id.clone(),
        advisory_type,
        severity,
        title: adv.title.clone(),
        description: adv.description.clone(),
        issued_at: adv.issued_at,
        cve_ids: adv.cve_ids.clone(),
        bz_ids: adv.bz_ids.clone(),
        bodhi_url: adv.bodhi_url.clone(),
        packages: adv.packages.clone(),
    }
}

fn host_mode_str(mode: HostMode) -> &'static str {
    match mode {
        HostMode::MutableFedora => "mutable_fedora",
        HostMode::AtomicRpmOstree => "atomic_rpm_ostree",
        HostMode::AtomicBootc => "atomic_bootc",
        HostMode::UniversalBlue => "universal_blue",
        HostMode::Unsupported => "unsupported",
    }
}

fn dbus_get_str(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    match &**map.get(key)? {
        Value::Str(s) => Some(s.to_string()),
        Value::U64(n) => Some(n.to_string()),
        Value::I64(n) => Some(n.to_string()),
        Value::U32(n) => Some(n.to_string()),
        Value::I32(n) => Some(n.to_string()),
        _ => None,
    }
}

fn dbus_get_bool(map: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    match &**map.get(key)? {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

fn dbus_get_i64(map: &HashMap<String, OwnedValue>, key: &str) -> Option<i64> {
    match &**map.get(key)? {
        Value::I64(n) => Some(*n),
        Value::I32(n) => Some(*n as i64),
        Value::U64(n) => Some(*n as i64),
        Value::U32(n) => Some(*n as i64),
        _ => None,
    }
}

fn dbus_get_str_list(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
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

fn parse_advisory_refs(val: Option<&OwnedValue>) -> (Vec<String>, Vec<String>, Option<String>) {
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
        let strs: Vec<String> = match elem {
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
                .collect(),
            Value::Structure(st) => st
                .fields()
                .iter()
                .filter_map(|p| match p {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
                .collect(),
            _ => continue,
        };
        if strs.len() < 2 {
            continue;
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
            bodhi_url = Some(u.clone());
        }
    }
    (cves, bzs, bodhi_url)
}

fn parse_advisory_colls(val: Option<&OwnedValue>) -> Vec<AdvisoryPackage> {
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
            let Value::Str(ks) = k else { continue };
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

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::{ConfinementTier, SearchEngine, SearchFilters};
    use tempfile::TempDir;

    fn test_gv_offset_size(len: usize) -> usize {
        if len <= 0xFF {
            1
        } else if len <= 0xFFFF {
            2
        } else if len <= 0xFFFF_FFFF {
            4
        } else {
            8
        }
    }

    fn test_gv_table_width(base_len: usize, slots: usize) -> usize {
        let mut osz = 1usize;
        loop {
            let total = base_len + slots * osz;
            let needed = test_gv_offset_size(total);
            if needed <= osz {
                return osz;
            }
            osz = needed;
        }
    }

    fn test_push_offset(out: &mut Vec<u8>, off: usize, osz: usize) {
        match osz {
            1 => out.push(off as u8),
            2 => out.extend_from_slice(&(off as u16).to_le_bytes()),
            4 => out.extend_from_slice(&(off as u32).to_le_bytes()),
            8 => out.extend_from_slice(&(off as u64).to_le_bytes()),
            _ => unreachable!(),
        }
    }

    fn test_build_tts_variant(metadata: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u64.to_le_bytes());
        payload.extend_from_slice(&0u64.to_le_bytes());
        payload.extend_from_slice(metadata.as_bytes());
        payload.push(0);
        let mut variant = payload;
        variant.push(0);
        variant.extend_from_slice(b"(tts)");
        variant
    }

    fn test_build_metadata_dict(metadata: &str) -> Vec<u8> {
        let variant = test_build_tts_variant(metadata);
        let mut ent = Vec::new();
        ent.extend_from_slice(b"xa.data\0");
        let k_end = ent.len();
        while ent.len() % 8 != 0 {
            ent.push(0);
        }
        ent.extend_from_slice(&variant);
        let w = test_gv_table_width(ent.len(), 1);
        test_push_offset(&mut ent, k_end, w);
        let mut arr = ent;
        let w = test_gv_table_width(arr.len(), 1);
        let end = arr.len();
        test_push_offset(&mut arr, end, w);
        arr
    }

    fn test_build_summary(entries: &[(&str, [u8; 32], Option<&str>)]) -> Vec<u8> {
        let mut arr = Vec::new();
        let mut ends = Vec::new();
        for (i, (ref_name, commit, metadata)) in entries.iter().enumerate() {
            if i > 0 {
                while arr.len() % 8 != 0 {
                    arr.push(0);
                }
            }
            let mut ent = Vec::new();
            ent.extend_from_slice(ref_name.as_bytes());
            ent.push(0);
            let k_end = ent.len();
            while ent.len() % 8 != 0 {
                ent.push(0);
            }
            let mut info = Vec::new();
            info.extend_from_slice(&0u64.to_le_bytes());
            info.extend_from_slice(commit);
            let ay_end = info.len();
            if let Some(meta) = metadata {
                info.extend_from_slice(&test_build_metadata_dict(meta));
            }
            let w = test_gv_table_width(info.len(), 1);
            test_push_offset(&mut info, ay_end, w);
            ent.extend_from_slice(&info);
            let w = test_gv_table_width(ent.len(), 1);
            test_push_offset(&mut ent, k_end, w);
            arr.extend_from_slice(&ent);
            ends.push(arr.len());
        }
        if !ends.is_empty() {
            let w = test_gv_table_width(arr.len(), ends.len());
            for e in ends {
                test_push_offset(&mut arr, e, w);
            }
        }
        let off0 = arr.len();
        let mut top = arr;
        let w = test_gv_table_width(top.len(), 1);
        test_push_offset(&mut top, off0, w);
        top
    }

    #[test]
    fn guard_treats_captive_portal_as_offline_and_enforces_24h_deferral() {
        let now = 1_760_100_000;

        // 1. Captive portal (Connectivity=2) ALWAYS blocks remote refresh, even past 24h!
        let portal = PowerNetworkState {
            metered: Some(NM_METERED_NO),
            connectivity: Some(NM_CONNECTIVITY_PORTAL),
            on_battery: Some(false),
            power_profile: Some("balanced".to_string()),
        };
        let dec = evaluate_sync_guard(&portal, true, true, false, None, now);
        assert!(!dec.allow_remote_refresh);
        assert!(dec.is_captive_portal);
        assert!(dec.is_offline);

        // 2. Metered (1 or 3) within 24h defers remote refresh
        let metered = PowerNetworkState {
            metered: Some(NM_METERED_GUESS_YES),
            connectivity: Some(NM_CONNECTIVITY_FULL),
            on_battery: Some(false),
            power_profile: Some("balanced".to_string()),
        };
        let recent = now - 3600;
        let dec_metered = evaluate_sync_guard(&metered, true, true, false, Some(recent), now);
        assert!(!dec_metered.allow_remote_refresh);
        assert!(dec_metered.is_metered);
        assert!(!dec_metered.deferral_expired_24h);

        // 3. Metered past 24h max deferral allows remote refresh
        let stale = now - MAX_REMOTE_DEFERRAL_SECS - 10;
        let dec_expired = evaluate_sync_guard(&metered, true, true, false, Some(stale), now);
        assert!(dec_expired.allow_remote_refresh);
        assert!(dec_expired.deferral_expired_24h);

        // 4. Power-saver within 24h defers remote refresh
        let power_saver = PowerNetworkState {
            metered: Some(NM_METERED_NO),
            connectivity: Some(NM_CONNECTIVITY_FULL),
            on_battery: Some(true),
            power_profile: Some("power-saver".to_string()),
        };
        let dec_ps = evaluate_sync_guard(&power_saver, true, true, false, Some(recent), now);
        assert!(!dec_ps.allow_remote_refresh);
        assert!(dec_ps.is_power_saver);

        // 5. `--local-only` always disables remote refresh regardless of deferral
        let online = PowerNetworkState {
            metered: Some(NM_METERED_NO),
            connectivity: Some(NM_CONNECTIVITY_FULL),
            on_battery: Some(false),
            power_profile: Some("performance".to_string()),
        };
        let dec_local = evaluate_sync_guard(&online, true, true, true, None, now);
        assert!(!dec_local.allow_remote_refresh);
    }

    #[tokio::test]
    async fn synthetic_sync_roundtrip_preflight_zero_wake_and_search() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path().join("boreal"));
        let fp_paths = FlatpakPaths::from_root(tmp.path().join("flatpak"));

        // Create synthetic AppStream XML (Flathub + Fedora OCI case mismatch + RPM)
        let xml_dir = tmp.path().join("xml");
        fs::create_dir_all(&xml_dir).unwrap();
        let flathub_xml = xml_dir.join("flathub.xml");
        fs::write(
            &flathub_xml,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.14" origin="flatpak">
  <component type="desktop-application">
    <id>org.mozilla.firefox</id>
    <name>Firefox</name>
    <summary>Fast, Private &amp; Safe Web Browser</summary>
    <project_license>MPL-2.0</project_license>
    <categories><category>Network</category><category>WebBrowser</category></categories>
    <keywords><keyword>browser</keyword><keyword>internet</keyword></keywords>
    <bundle type="flatpak" runtime="org.freedesktop.Platform/x86_64/24.08">app/org.mozilla.firefox/x86_64/stable</bundle>
    <custom>
      <value key="flathub::verification::verified">true</value>
      <value key="flathub::verification::method">website</value>
      <value key="flathub::verification::website">mozilla.org</value>
      <value key="flathub::manifest">https://github.com/flathub/org.mozilla.firefox</value>
    </custom>
  </component>
  <component type="desktop-application">
    <id>org.gimp.GIMP</id>
    <name>GIMP</name>
    <summary>Create images and edit photographs</summary>
    <project_license>GPL-3.0-or-later</project_license>
    <categories><category>Graphics</category></categories>
    <bundle type="flatpak">app/org.gimp.GIMP/x86_64/stable</bundle>
  </component>
  <component type="desktop-application">
    <id>com.obsproject.Studio</id>
    <name>OBS Studio</name>
    <summary>Live streaming and video recording software</summary>
    <project_license>GPL-2.0-or-later</project_license>
    <categories><category>AudioVideo</category></categories>
    <bundle type="flatpak">app/com.obsproject.Studio/x86_64/stable</bundle>
  </component>
</components>"#,
        )
        .unwrap();

        let fedora_oci_xml = xml_dir.join("fedora-oci.xml");
        fs::write(
            &fedora_oci_xml,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.14" origin="flatpak">
  <component type="desktop-application">
    <id>org.mozilla.Firefox</id>
    <name>Firefox</name>
    <summary>Fedora Flatpak Firefox Web Browser</summary>
    <project_license>MPL-2.0</project_license>
    <bundle type="flatpak">app/org.mozilla.Firefox/x86_64/stable</bundle>
  </component>
</components>"#,
        )
        .unwrap();

        let sources = vec![
            CatalogSource {
                source_id: "flatpak:system:flathub".to_string(),
                origin: "flathub".to_string(),
                source_kind: SourceKind::Flatpak,
                scope: InstallScope::System,
                xml_path: flathub_xml,
                icon_dirs: Vec::new(),
                fingerprint: None,
            },
            CatalogSource {
                source_id: "flatpak:system:fedora".to_string(),
                origin: "fedora".to_string(),
                source_kind: SourceKind::Flatpak,
                scope: InstallScope::System,
                xml_path: fedora_oci_xml,
                icon_dirs: Vec::new(),
                fingerprint: None,
            },
        ];

        let summary_dir = fp_paths.system_root.join("repo/tmp/cache/summaries");
        fs::create_dir_all(&summary_dir).unwrap();
        let gimp_meta = "[Application]\nname=org.gimp.GIMP\n\n[Context]\nsockets=wayland;x11;\ndevices=all;\nfilesystems=host;\n";
        let flathub_summary = test_build_summary(&[(
            "app/org.gimp.GIMP/x86_64/stable",
            [0x55; 32],
            Some(gimp_meta),
        )]);
        fs::write(summary_dir.join("flathub.summary"), &flathub_summary).unwrap();

        let cfg = SyncConfig {
            paths: paths.clone(),
            data_dir: None,
            force: false,
            local_only: true,
            skip_rpm: true,
            respect_metered: true,
            respect_power_saver: true,
            precache_icons: false,
            notify_daemon: false,
            locale: Some("en_US".to_string()),
        };

        // Run 1: Full synthetic build
        let s1 = run_sync_internal(
            cfg.clone(),
            SyncRuntimeOverrides {
                appstream_sources: Some(sources.clone()),
                flatpak_paths: Some(fp_paths.clone()),
                power_network: Some(PowerNetworkState::default()),
                host_mode: Some(HostMode::MutableFedora),
                skip_flatpak_cli_updates: true,
            },
        )
        .await
        .expect("synthetic sync #1 failed");

        assert!(!s1.skipped_unchanged);
        assert_eq!(s1.generation, 1);
        assert!(
            s1.apps_inserted >= 160,
            "expected >=160 apps with CLI overlay"
        );
        for sec in HOME_SECTIONS {
            assert!(
                s1.home_cache_sections.contains_key(*sec),
                "missing home_cache section '{sec}'"
            );
        }

        // Verify Firefox deduplicated across Flathub (`org.mozilla.firefox`) & Fedora OCI (`org.mozilla.Firefox`)
        let db = CatalogDb::open_current(&paths).unwrap();
        let ff = db
            .get_app_by_canonical_id("org.mozilla.firefox")
            .unwrap()
            .expect("org.mozilla.firefox should exist");
        let ff_pkgs = db.get_packages_for_app(ff.app_id).unwrap();
        assert_eq!(
            ff_pkgs.len(),
            2,
            "Firefox should merge Flathub + Fedora OCI"
        );
        assert!(ff.is_verified);
        assert_eq!(ff.trust_tier, TrustTier::Tier1OfficialOrVerifiedFoss);
        assert_eq!(
            db.get_meta("engine_version").unwrap().as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );

        // Non-installed Flathub app gets permissions from cached summary metadata.
        let gimp = db
            .get_app_by_canonical_id("org.gimp.GIMP")
            .unwrap()
            .expect("org.gimp.GIMP should exist");
        let gimp_perms = db.get_permissions_for_app(gimp.app_id).unwrap();
        assert!(gimp_perms.iter().any(|p| {
            p.perm_category == "socket"
                && p.perm_target == "wayland"
                && p.source == "static_manifest"
        }));
        assert!(
            gimp_perms
                .iter()
                .any(|p| { p.perm_category == "device" && p.perm_target == "all" })
        );
        let (gimp_tier, _) =
            boreal_core::trust::classify_confinement(SourceKind::Flatpak, &gimp_perms, &[]);
        assert_ne!(gimp_tier, ConfinementTier::StrictSandbox);

        // Verify SearchEngine queries (`rg`, `firfox`, `gimp`, `obs`, `ffmp`)
        let engine = SearchEngine::new();
        let filters = SearchFilters::default();
        let hits_rg = engine.search(&db, "rg", &filters).unwrap();
        assert_eq!(hits_rg[0].canonical_id, "ripgrep");
        let hits_typo = engine.search(&db, "firfox", &filters).unwrap();
        assert_eq!(hits_typo[0].canonical_id, "org.mozilla.firefox");
        let hits_gimp = engine.search(&db, "gimp", &filters).unwrap();
        assert_eq!(hits_gimp[0].canonical_id, "org.gimp.GIMP");
        let hits_obs = engine.search(&db, "obs", &filters).unwrap();
        assert_eq!(hits_obs[0].canonical_id, "com.obsproject.Studio");
        let hits_ffmp = engine.search(&db, "ffmp", &filters).unwrap();
        assert!(
            hits_ffmp[0].canonical_id.contains("ffmpeg")
                || hits_ffmp[0].display_name.eq_ignore_ascii_case("ffmpeg"),
            "unexpected top hit for ffmp: {:?}",
            hits_ffmp.first()
        );
        let wayland_filters = SearchFilters {
            wayland_only: true,
            limit: 50,
            ..Default::default()
        };
        let wayland_hits = engine.search(&db, "gimp", &wayland_filters).unwrap();
        assert!(
            wayland_hits
                .iter()
                .any(|h| h.canonical_id == "org.gimp.GIMP"),
            "uninstalled Flathub app with wayland socket should match --wayland"
        );
        let strict_filters = SearchFilters {
            strict_sandbox_only: true,
            limit: 50,
            ..Default::default()
        };
        let strict_hits = engine.search(&db, "gimp", &strict_filters).unwrap();
        assert!(
            !strict_hits
                .iter()
                .any(|h| h.canonical_id == "org.gimp.GIMP"),
            "app with devices=all/filesystem=host must not match --strict-sandbox"
        );
        drop(db);

        // Run 2: Pre-Flight Zero-Wake Check (must skip in <15 ms!)
        let s2 = run_sync_internal(
            cfg.clone(),
            SyncRuntimeOverrides {
                appstream_sources: Some(sources.clone()),
                flatpak_paths: Some(fp_paths.clone()),
                power_network: Some(PowerNetworkState::default()),
                host_mode: Some(HostMode::MutableFedora),
                skip_flatpak_cli_updates: true,
            },
        )
        .await
        .expect("synthetic sync #2 failed");
        assert!(s2.skipped_unchanged);
        assert_eq!(s2.generation, 1);

        // Run 3: `--force` rebuilds Generation 2 and GCs Generation 1!
        let mut force_cfg = cfg;
        force_cfg.force = true;
        let s3 = run_sync_internal(
            force_cfg,
            SyncRuntimeOverrides {
                appstream_sources: Some(sources),
                flatpak_paths: Some(fp_paths),
                power_network: Some(PowerNetworkState::default()),
                host_mode: Some(HostMode::MutableFedora),
                skip_flatpak_cli_updates: true,
            },
        )
        .await
        .expect("synthetic sync #3 (--force) failed");
        assert!(!s3.skipped_unchanged);
        assert_eq!(s3.generation, 2);
        assert!(s3.gc_removed_generations.contains(&1));
    }

    /// Live strictly read-only Fedora 45 full AppStream + Flatpak + CLI overlay sync & search benchmark.
    #[tokio::test]
    async fn live_f45_sync_skip_rpm_and_sub10ms_search_benchmark() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());

        let cfg = SyncConfig {
            paths: paths.clone(),
            data_dir: None,
            force: true,
            local_only: true,
            skip_rpm: true,
            respect_metered: true,
            respect_power_saver: true,
            precache_icons: true,
            notify_daemon: false,
            locale: Some("en_US".to_string()),
        };

        let summary = run_sync(cfg.clone())
            .await
            .expect("live Fedora 45 skip-rpm sync failed");

        eprintln!(
            "[live-sync skip-rpm] gen={}, total={}ms (A={}ms, C={}ms, D={}ms, E={}ms, F={}ms), \
             appstream_srcs={}, components={}, merges={}, fp_apps={}, cli_overlay={}, \
             apps={}, pkgs={}, bins={}, perms={}, icons_precached={}, db_size={:.2} MiB",
            summary.generation,
            summary.timings.total_ms,
            summary.timings.stage_a_appstream_ms,
            summary.timings.stage_c_flatpak_ms,
            summary.timings.stage_d_merge_ms,
            summary.timings.stage_e_db_build_ms,
            summary.timings.stage_f_media_notify_ms,
            summary.appstream_sources_count,
            summary.appstream_components_count,
            summary.appstream_merges_applied,
            summary.flatpak_installed_apps_count,
            summary.cli_overlay_count,
            summary.apps_inserted,
            summary.packages_inserted,
            summary.binaries_inserted,
            summary.permissions_inserted,
            summary.icons_precached,
            summary.db_size_bytes as f64 / (1024.0 * 1024.0),
        );

        assert!(!summary.skipped_unchanged);
        assert!(summary.appstream_sources_count >= 2);
        assert!(summary.apps_inserted >= 500);
        assert!(summary.cli_overlay_count >= 164);
        assert_eq!(summary.id_equivalences_count, 33);
        for sec in HOME_SECTIONS {
            assert!(
                summary.home_cache_sections.get(*sec).copied().unwrap_or(0) > 0,
                "home_cache section '{sec}' should be non-empty on live Fedora 45"
            );
        }

        // Verify Pre-Flight Zero-Wake Check on second run (<15 ms target!)
        let mut noop_cfg = cfg;
        noop_cfg.force = false;
        let noop = run_sync(noop_cfg)
            .await
            .expect("live Fedora 45 no-op pre-flight sync failed");
        eprintln!(
            "[live-sync preflight no-op] skipped={}, preflight={}ms, total={}ms",
            noop.skipped_unchanged, noop.timings.preflight_ms, noop.timings.total_ms
        );
        assert!(noop.skipped_unchanged);

        // Benchmark live SearchEngine queries (`rg`, `firfox`, `gimp`, `obs`, `ffmp`)
        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let filters = SearchFilters::default();

        // Warm SQLite page cache once, then measure each query strictly.
        let _ = engine.search(&db, "firefox", &filters).unwrap();

        for (query, expected_substr) in [
            ("rg", "ripgrep"),
            ("firfox", "firefox"),
            ("gimp", "gimp"),
            ("obs", "obs"),
            ("ffmp", "ffmpeg"),
        ] {
            let t0 = Instant::now();
            let hits = engine.search(&db, query, &filters).unwrap();
            let us = t0.elapsed().as_micros();
            let top = hits
                .first()
                .map(|h| format!("{} ({})", h.display_name, h.canonical_id))
                .unwrap_or_else(|| "<none>".to_string());
            eprintln!(
                "[live-search skip-rpm] query={query:?} -> {:.2} ms, hits={}, top={top}",
                us as f64 / 1000.0,
                hits.len()
            );
            assert!(!hits.is_empty(), "expected hits for query '{query}'");
            assert!(
                us < 10_000,
                "search query '{query}' took {:.2} ms (expected <10 ms)",
                us as f64 / 1000.0
            );
            let top_hay = format!(
                "{} {}",
                hits[0].canonical_id.to_ascii_lowercase(),
                hits[0].display_name.to_ascii_lowercase()
            );
            assert!(
                top_hay.contains(expected_substr),
                "expected top hit for '{query}' to contain '{expected_substr}', got '{top}'"
            );
        }
    }

    /// Full live strictly read-only Fedora 45 sync WITH Stage B single-session `dnf5daemon` RPM
    /// stream + AppStream + Flatpak + CLI overlay into a tempdir, plus full-corpus search benchmark.
    #[tokio::test]
    async fn live_f45_full_sync_with_live_rpm_stream_and_search() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());

        let cfg = SyncConfig {
            paths: paths.clone(),
            data_dir: None,
            force: true,
            local_only: true,
            skip_rpm: false,
            respect_metered: true,
            respect_power_saver: true,
            precache_icons: true,
            notify_daemon: false,
            locale: Some("en_US".to_string()),
        };

        let summary = run_sync(cfg.clone())
            .await
            .expect("live Fedora 45 full sync failed");

        eprintln!(
            "[live-sync FULL] gen={}, total={}ms (A={}ms, B={}ms, C={}ms, D={}ms, E={}ms, F={}ms), \
             rpm_avail={}, rpm_inst={}, groups={}, fp_apps={}, apps={}, pkgs={}, bins={}, \
             perms={}, anti_features={}, db_size={:.2} MiB",
            summary.generation,
            summary.timings.total_ms,
            summary.timings.stage_a_appstream_ms,
            summary.timings.stage_b_rpm_ms,
            summary.timings.stage_c_flatpak_ms,
            summary.timings.stage_d_merge_ms,
            summary.timings.stage_e_db_build_ms,
            summary.timings.stage_f_media_notify_ms,
            summary.rpm_available_count,
            summary.rpm_installed_count,
            summary.comps_groups_count,
            summary.flatpak_installed_apps_count,
            summary.apps_inserted,
            summary.packages_inserted,
            summary.binaries_inserted,
            summary.permissions_inserted,
            summary.anti_features_inserted,
            summary.db_size_bytes as f64 / (1024.0 * 1024.0),
        );

        assert!(!summary.skipped_unchanged);
        assert!(
            summary.rpm_available_count > 50_000,
            "expected >50k available RPMs"
        );
        assert!(
            summary.rpm_installed_count > 500,
            "expected >500 installed RPMs"
        );
        assert!(
            summary.binaries_inserted > 1_000,
            "expected >1k real existing host binaries, got {}",
            summary.binaries_inserted
        );
        assert!(
            summary.warnings.is_empty(),
            "unexpected sync warnings: {:?}",
            summary.warnings
        );

        // Verify Pre-Flight Zero-Wake Check skips full sync without waking dnf5daemon!
        let mut noop_cfg = cfg;
        noop_cfg.force = false;
        let noop = run_sync(noop_cfg)
            .await
            .expect("live Fedora 45 full pre-flight check failed");
        eprintln!(
            "[live-sync FULL preflight] skipped={}, preflight={}ms, total={}ms",
            noop.skipped_unchanged, noop.timings.preflight_ms, noop.timings.total_ms
        );
        assert!(noop.skipped_unchanged);

        // Benchmark live SearchEngine across ALL 80,000+ Fedora 45 packages!
        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let filters = SearchFilters::default();
        let _ = engine.search(&db, "firefox", &filters).unwrap();

        for (query, expected_substr) in [
            ("rg", "ripgrep"),
            ("firfox", "firefox"),
            ("gimp", "gimp"),
            ("obs", "obs"),
            ("ffmp", "ffmpeg"),
        ] {
            let t0 = Instant::now();
            let hits = engine.search(&db, query, &filters).unwrap();
            let us = t0.elapsed().as_micros();
            let top = hits
                .first()
                .map(|h| format!("{} ({})", h.display_name, h.canonical_id))
                .unwrap_or_else(|| "<none>".to_string());
            eprintln!(
                "[live-search FULL 80k] query={query:?} -> {:.2} ms, hits={}, top={top}",
                us as f64 / 1000.0,
                hits.len()
            );
            assert!(!hits.is_empty(), "expected hits for query '{query}'");
            // Enforce strict <10 ms in release builds (unoptimized debug builds allow 40 ms headroom on 80k+ corpus).
            let latency_budget_us: u128 = if cfg!(debug_assertions) {
                40_000
            } else {
                10_000
            };
            assert!(
                us < latency_budget_us,
                "full-corpus search query '{query}' took {:.2} ms (budget {:.1} ms)",
                us as f64 / 1000.0,
                latency_budget_us as f64 / 1000.0
            );
            let top_hay = format!(
                "{} {}",
                hits[0].canonical_id.to_ascii_lowercase(),
                hits[0].display_name.to_ascii_lowercase()
            );
            assert!(
                top_hay.contains(expected_substr),
                "expected top hit for '{query}' to contain '{expected_substr}', got '{top}'"
            );
        }
    }

    #[test]
    fn overlay_only_cli_entries_are_not_fedora_verified() {
        let entry = CliOverlayEntry {
            rpm: "ripgrep".to_string(),
            homebrew: Some("ripgrep".to_string()),
            name: "ripgrep".to_string(),
            binaries: vec!["rg".to_string()],
            categories: vec!["Development".to_string()],
            tags: vec!["search".to_string()],
            summary: "Fast recursive search".to_string(),
            homepage: None,
            example: Some("rg foo".to_string()),
            pop_tier: 1,
        };

        // No matching RPM => curated overlay metadata only, Tier 5, not Fedora verified.
        let (cand, _) = build_candidate_from_cli_overlay(
            &entry,
            None,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(cand.origin, "cli-overlay");
        assert_eq!(cand.trust_tier, TrustTier::Tier5UnverifiedLocal);
        assert!(!cand.is_verified);
        assert!(cand.verify_method.is_none());
        assert!(cand.verify_detail.is_none());

        let mock_rpm = StreamedRpmPackage {
            name: "ripgrep".to_string(),
            epoch: String::new(),
            version: "14.1".to_string(),
            release: "1.fc45".to_string(),
            evr: "14.1-1.fc45".to_string(),
            arch: "x86_64".to_string(),
            repo_id: String::new(),
            from_repo_id: None,
            is_installed: true,
            download_size: 0,
            install_size: 0,
            summary: String::new(),
            url: None,
            license: Some("MIT".to_string()),
            source_rpm: None,
            reason: "user".to_string(),
            build_time: 0,
            install_time: 0,
            binary_paths: vec!["/usr/bin/rg".to_string()],
            binary_names: vec!["rg".to_string()],
            provides_shared_libs: false,
        };

        // Real RPM match with blank repository id => "local", never Fedora verified.
        let merged_local = RpmMergedInfo {
            primary: mock_rpm.clone(),
            is_installed: true,
            installed_evr: None,
            available_evr: None,
            has_update: false,
        };
        let (cand_local, _) = build_candidate_from_cli_overlay(
            &entry,
            Some(&merged_local),
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(cand_local.origin, "local");
        assert_ne!(
            cand_local.trust_tier,
            TrustTier::Tier1OfficialOrVerifiedFoss
        );
        assert!(!cand_local.is_verified);
        assert!(cand_local.verify_method.is_none());
        assert!(cand_local.verify_detail.is_none());

        // Official Fedora origin remains Tier 1 verified.
        let mut official_rpm = mock_rpm;
        official_rpm.repo_id = "fedora".to_string();
        let merged_official = RpmMergedInfo {
            primary: official_rpm,
            is_installed: true,
            installed_evr: None,
            available_evr: None,
            has_update: false,
        };
        let (cand_official, _) = build_candidate_from_cli_overlay(
            &entry,
            Some(&merged_official),
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(cand_official.origin, "fedora");
        assert_eq!(
            cand_official.trust_tier,
            TrustTier::Tier1OfficialOrVerifiedFoss
        );
        assert!(cand_official.is_verified);
    }
    #[tokio::test]
    async fn preflight_engine_version_and_homebrew_gating() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path().join("boreal"));
        let fp_paths = FlatpakPaths::from_root(tmp.path().join("flatpak"));
        let cfg = SyncConfig {
            paths: paths.clone(),
            data_dir: None,
            force: false,
            local_only: true,
            skip_rpm: true,
            respect_metered: true,
            respect_power_saver: true,
            precache_icons: false,
            notify_daemon: false,
            locale: Some("en_US".to_string()),
        };
        let make_overrides = || SyncRuntimeOverrides {
            appstream_sources: Some(Vec::new()),
            flatpak_paths: Some(fp_paths.clone()),
            power_network: Some(PowerNetworkState::default()),
            host_mode: Some(HostMode::Unsupported),
            skip_flatpak_cli_updates: true,
        };

        let s1 = run_sync_internal(cfg.clone(), make_overrides())
            .await
            .expect("overlay-only sync #1 failed");
        assert!(!s1.skipped_unchanged);
        assert_eq!(s1.generation, 1);

        let db = CatalogDb::open_current(&paths).unwrap();
        assert_eq!(
            db.get_meta("engine_version").unwrap().as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        let conn = rusqlite::Connection::open(db.db_path()).unwrap();
        let brew_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM packages WHERE source_kind='homebrew'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(brew_count, 0, "no phantom Homebrew candidates without brew");
        let cli_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM packages WHERE origin='cli-overlay'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            cli_count > 0,
            "CLI overlay packages should still be present"
        );
        conn.execute(
            "UPDATE meta SET value='0.0.0' WHERE key='engine_version'",
            [],
        )
        .unwrap();
        drop(conn);
        drop(db);

        let s2 = run_sync_internal(cfg.clone(), make_overrides())
            .await
            .expect("sync after engine_version mismatch failed");
        assert!(!s2.skipped_unchanged);
        assert_eq!(s2.generation, 2);

        let db = CatalogDb::open_current(&paths).unwrap();
        let conn = rusqlite::Connection::open(db.db_path()).unwrap();
        conn.execute("DELETE FROM meta WHERE key='engine_version'", [])
            .unwrap();
        drop(conn);
        drop(db);

        let s3 = run_sync_internal(cfg.clone(), make_overrides())
            .await
            .expect("sync after missing engine_version failed");
        assert!(!s3.skipped_unchanged);
        assert_eq!(s3.generation, 3);
    }

    #[test]
    fn cli_overlay_host_installed_binary_filtering_and_license_fallback() {
        let entry = CliOverlayEntry {
            rpm: "definitely-missing-overlay-pkg".to_string(),
            homebrew: Some("missing-overlay-formula".to_string()),
            name: "Shell Tool".to_string(),
            binaries: vec!["sh".to_string(), "boreal-missing-binary-xyz".to_string()],
            categories: vec!["Development".to_string()],
            tags: vec!["shell".to_string()],
            summary: "Test tool".to_string(),
            homepage: None,
            example: None,
            pop_tier: 1,
        };
        let (cand, extra) = build_candidate_from_cli_overlay(
            &entry,
            None,
            None,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(cand.license_spdx.as_deref(), Some("MIT"));
        assert!(cand.is_foss);
        if Path::new("/usr/bin/sh").is_file() {
            assert!(cand.is_installed);
            assert_eq!(extra.install_reason, "user");
            assert!(
                extra
                    .binary_entries
                    .iter()
                    .any(|(b, p)| b == "sh" && p == "/usr/bin/sh")
            );
        }
        assert!(
            !extra
                .binary_entries
                .iter()
                .any(|(b, _)| b == "boreal-missing-binary-xyz")
        );
        assert!(
            extra
                .binary_entries
                .iter()
                .all(|(_, p)| Path::new(p).is_file())
        );

        let (brew_cand, brew_extra) =
            build_homebrew_cli_candidate(&entry, "missing-overlay-formula", None);
        assert_eq!(brew_cand.license_spdx.as_deref(), Some("MIT"));
        assert!(
            brew_extra
                .binary_entries
                .iter()
                .all(|(_, p)| Path::new(p).is_file())
        );
        assert!(
            !brew_extra
                .binary_entries
                .iter()
                .any(|(_, p)| p == "/usr/bin/sh")
        );
    }
}
