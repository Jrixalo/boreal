// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Standalone catalog synchronization for `boreal sync`.
//!
//! Attempts to delegate to a sibling `boreal-sync` executable if it advances the active
//! catalog generation; otherwise runs a complete, fast built-in AppStream + Flatpak +
//! CLI overlay (+ optional DNF5 RPM) sync directly into `boreal_core::CatalogBuilder`.

use anyhow::{Context, Result};
use boreal_appstream::{
    AppStreamComponent, LocaleChain, discover_all_catalogs, load_all_catalogs,
    load_cli_overlay_with_user_override, load_id_equivalences,
};
use boreal_backends::flatpak::{
    installed_flatpak_binary_entries, permission_entries_from_metadata_str,
};
use boreal_backends::{
    Dnf5Backend, FlatpakBackend, FlatpakPaths, HostProbe, InstalledFlatpakRef, RpmListOptions,
    StreamedRpmPackage,
};
use boreal_core::trust::is_fedora_official_rpm_origin;
use boreal_core::{
    AntiFeatureInput, AppKind, AppRecord, BinaryRecord, BorealPaths, CatalogBuilder, CatalogDb,
    CliOverlayEntry, HostMode, IdentityMerger, InstallScope, PackageRecord, PermissionEntry,
    ProvenanceInput, SourceCandidate, SourceKind, SourcePolicyProfile, SyncStateRecord, TrustInput,
    TrustTier, WaylandFitInput, assess_trust, is_foss_spdx, normalize_search_key,
    strip_desktop_suffix,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

/// Sync engine version recorded in catalog metadata to invalidate stale catalogs after upgrades.
const CATALOG_ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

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

/// Options controlling `boreal sync`.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub force: bool,
    pub local_only: bool,
    pub skip_rpm: bool,
    pub data_dir: Option<PathBuf>,
    pub root_override: Option<PathBuf>,
}

/// Machine-readable report returned after catalog synchronization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub engine: String,
    pub generation: u64,
    pub db_path: String,
    pub sources_discovered: usize,
    pub components_parsed: usize,
    pub cli_overlay_entries: usize,
    pub installed_flatpaks: usize,
    pub rpm_packages_indexed: usize,
    pub apps_written: usize,
    pub packages_written: usize,
    pub binaries_written: usize,
    pub duration_ms: u64,
    pub warnings: Vec<String>,
}

/// Run catalog synchronization: tries sibling `boreal-sync` first if available,
/// seamlessly falling back to the built-in Rust sync engine so `boreal` always works standalone.
pub async fn run_sync(paths: &BorealPaths, opts: &SyncOptions) -> Result<SyncReport> {
    let prev_gen = CatalogDb::open_current(paths)
        .ok()
        .and_then(|db| db.generation());

    if opts.data_dir.is_none()
        && let Some(report) = try_sibling_boreal_sync(paths, opts, prev_gen).await
    {
        return Ok(report);
    }

    run_builtin_sync(paths, opts).await
}

async fn try_sibling_boreal_sync(
    paths: &BorealPaths,
    opts: &SyncOptions,
    prev_gen: Option<u64>,
) -> Option<SyncReport> {
    let bin = find_sibling_boreal_sync()?;
    let started = std::time::Instant::now();

    let mut cmd = tokio::process::Command::new(&bin);
    if opts.force {
        cmd.arg("--force");
    }
    if opts.local_only {
        cmd.arg("--local-only");
    }
    if opts.skip_rpm {
        cmd.arg("--skip-rpm");
    }
    if let Some(root) = &opts.root_override {
        cmd.arg("--root").arg(root);
    }

    let output = cmd.output().await.ok()?;
    if !output.status.success() {
        debug!(
            bin = %bin.display(),
            status = %output.status,
            "sibling boreal-sync exited non-zero; falling back to built-in sync"
        );
        return None;
    }

    // Verify that sibling boreal-sync actually created or advanced catalog.current
    // (protects against running against an unimplemented stub binary).
    let db = CatalogDb::open_current(paths).ok()?;
    let new_gen = db.generation()?;
    if Some(new_gen) == prev_gen && !opts.force {
        // Still check it has apps
        let stats = db.catalog_stats().ok()?;
        if stats.apps_count == 0 {
            return None;
        }
    } else if Some(new_gen) == prev_gen {
        return None;
    }

    let stats = db.catalog_stats().ok()?;
    Some(SyncReport {
        engine: format!("boreal-sync ({})", bin.display()),
        generation: new_gen,
        db_path: db.db_path().display().to_string(),
        sources_discovered: db.list_sync_states().map(|v| v.len()).unwrap_or(0),
        components_parsed: stats.apps_count as usize,
        cli_overlay_entries: 0,
        installed_flatpaks: installed_flatpak_ref_count(&FlatpakBackend::new()),
        rpm_packages_indexed: stats.packages_count as usize,
        apps_written: stats.apps_count as usize,
        packages_written: stats.packages_count as usize,
        binaries_written: stats.binaries_count as usize,
        duration_ms: started.elapsed().as_millis() as u64,
        warnings: Vec::new(),
    })
}

/// Count installed Flatpak app/addon refs with the same semantics as the built-in
/// sync path (`include_runtimes = false`). A failed Flatpak query degrades to 0.
fn installed_flatpak_ref_count(backend: &FlatpakBackend) -> usize {
    backend
        .list_installed_refs(false)
        .map(|refs| refs.len())
        .unwrap_or(0)
}

fn find_sibling_boreal_sync() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("boreal-sync");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("boreal-sync");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Origin assigned to curated CLI overlay entries with no backing installed RPM.
pub(crate) const CLI_OVERLAY_ORIGIN: &str = "cli-overlay";
/// Non-Fedora origin fallback for a real installed RPM whose repository id is unknown.
pub(crate) const UNKNOWN_RPM_ORIGIN: &str = "local";

/// Provenance assigned to a curated CLI overlay source candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OverlayProvenance {
    pub origin: String,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub verify_method: Option<String>,
    pub verify_detail: Option<String>,
}

/// Derive honest provenance for a curated CLI overlay entry.
///
/// `rpm_hit_origin` is `None` when no installed RPM matches the overlay entry, and
/// `Some(origin)` when a matching RPM exists (empty when its repository id is unknown).
/// Only real official Fedora RPM origins may receive Tier 1 Fedora Koji verification.
pub(crate) fn overlay_provenance(rpm_hit_origin: Option<&str>) -> OverlayProvenance {
    let Some(raw_origin) = rpm_hit_origin else {
        return OverlayProvenance {
            origin: CLI_OVERLAY_ORIGIN.to_string(),
            trust_tier: TrustTier::Tier5UnverifiedLocal,
            is_verified: false,
            verify_method: None,
            verify_detail: None,
        };
    };

    let origin = raw_origin.trim();
    if origin.is_empty() {
        return OverlayProvenance {
            origin: UNKNOWN_RPM_ORIGIN.to_string(),
            trust_tier: TrustTier::Tier5UnverifiedLocal,
            is_verified: false,
            verify_method: None,
            verify_detail: None,
        };
    }

    if is_fedora_official_rpm_origin(origin) {
        return OverlayProvenance {
            origin: origin.to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("fedora-official".to_string()),
            verify_detail: Some("Fedora Koji".to_string()),
        };
    }

    let (trust_tier, _) = boreal_core::classify_provenance(&ProvenanceInput {
        source_kind: Some(SourceKind::Rpm),
        origin,
        is_gpg_signed: false,
        signed_by_fedora_key: false,
        ..Default::default()
    });
    OverlayProvenance {
        origin: origin.to_string(),
        trust_tier,
        is_verified: false,
        verify_method: None,
        verify_detail: None,
    }
}

/// Fast built-in AppStream + Flatpak + CLI overlay (+ optional RPM) sync into `CatalogBuilder`.
pub async fn run_builtin_sync(paths: &BorealPaths, opts: &SyncOptions) -> Result<SyncReport> {
    let started = std::time::Instant::now();
    let now = jiff::Timestamp::now().as_second();
    let mut warnings = Vec::new();

    let host = HostProbe::detect().await;
    let profile = match host.mode {
        HostMode::MutableFedora => SourcePolicyProfile::FedoraBalanced,
        HostMode::AtomicRpmOstree
        | HostMode::AtomicBootc
        | HostMode::UniversalBlue
        | HostMode::Unsupported => SourcePolicyProfile::AtomicDefault,
    };

    let mut merger = IdentityMerger::new(profile);

    // Load curated id-equivalences.json if present
    if let Some(eq_path) = find_data_file(opts.data_dir.as_deref(), "id-equivalences.json") {
        match load_id_equivalences(&eq_path) {
            Ok(eq_map) => {
                for entry in eq_map.entries() {
                    for alias in &entry.aliases {
                        merger.with_equivalence(alias, &entry.canonical_id);
                    }
                }
            }
            Err(err) => warnings.push(format!(
                "Failed to load id-equivalences from {}: {err}",
                eq_path.display()
            )),
        }
    }

    // Load curated CLI overlay + optional user TOML override
    let user_toml = paths.config_dir.join("cli-overlay.toml");
    let cli_overlay: Vec<CliOverlayEntry> =
        if let Some(cli_path) = find_data_file(opts.data_dir.as_deref(), "cli-overlay.json") {
            match load_cli_overlay_with_user_override(
                &cli_path,
                user_toml.is_file().then_some(user_toml.as_path()),
            ) {
                Ok(entries) => entries,
                Err(err) => {
                    warnings.push(format!(
                        "Failed to load cli-overlay from {}: {err}",
                        cli_path.display()
                    ));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

    // Discover & parse live AppStream catalogs (RPM + System & User Flatpak)
    let locale = LocaleChain::from_env();
    let discovered = discover_all_catalogs(true);
    let icon_dirs_by_source: HashMap<(SourceKind, String, InstallScope), Vec<PathBuf>> = discovered
        .iter()
        .map(|s| {
            (
                (s.source_kind, s.origin.clone(), s.scope),
                s.icon_dirs.clone(),
            )
        })
        .collect();

    let loaded = load_all_catalogs(&discovered, &locale)
        .context("failed to load discovered AppStream catalogs")?;
    if loaded.total_skipped_malformed > 0 {
        warnings.push(format!(
            "Skipped {} malformed AppStream XML component(s)",
            loaded.total_skipped_malformed
        ));
    }

    // Read installed Flatpak refs directly from disk (zero root)
    let fp_backend = FlatpakBackend::new();
    let installed_flatpaks = fp_backend.list_installed_refs(false).unwrap_or_default();
    let flatpak_remote_perms = collect_cached_flatpak_permissions(&fp_backend, &loaded.components);
    let installed_fp_map: HashMap<(String, InstallScope), InstalledFlatpakRef> = installed_flatpaks
        .iter()
        .map(|r| ((r.app_id.clone(), r.scope), r.clone()))
        .collect();
    let installed_fp_by_id: HashMap<String, InstalledFlatpakRef> = installed_flatpaks
        .iter()
        .map(|r| (r.app_id.to_ascii_lowercase(), r.clone()))
        .collect();

    // Optionally stream installed RPM packages via dnf5daemon (fast system_only query)
    let rpm_packages: Vec<StreamedRpmPackage> = if !opts.local_only && !opts.skip_rpm {
        let dnf = Dnf5Backend::new();
        let rpm_opts = RpmListOptions {
            scope: "installed".to_string(),
            with_src: false,
            latest_limit: None,
            ..RpmListOptions::default()
        };
        match dnf.list_available_and_installed_stream(rpm_opts).await {
            Ok(pkgs) => pkgs,
            Err(err) => {
                warn!(error = %err, "dnf5daemon RPM stream unavailable during sync; continuing with AppStream + Flatpak");
                warnings.push(format!(
                    "Skipped live dnf5daemon RPM stream ({err}); AppStream & Flatpak synced"
                ));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let installed_rpm_by_name: HashMap<String, &StreamedRpmPackage> = rpm_packages
        .iter()
        .map(|p| (p.name.to_ascii_lowercase(), p))
        .collect();

    // Build SourceCandidates from AppStream components
    let mut candidates: Vec<SourceCandidate> =
        Vec::with_capacity(loaded.components.len() + cli_overlay.len() + installed_flatpaks.len());
    let mut extra_pkg_meta: HashMap<(SourceKind, String, String, InstallScope), ExtraPkgMeta> =
        HashMap::new();

    for comp in &loaded.components {
        let icon_dirs = icon_dirs_by_source
            .get(&(comp.source_kind, comp.origin.clone(), comp.scope))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cand = component_to_candidate(
            comp,
            icon_dirs,
            &installed_fp_map,
            &installed_fp_by_id,
            &installed_rpm_by_name,
            fp_backend.paths(),
            &mut extra_pkg_meta,
        );
        candidates.push(cand);
    }

    // Ensure every installed Flatpak app appears even if its AppStream XML is absent
    for fp in &installed_flatpaks {
        let already = candidates.iter().any(|c| {
            c.source_kind == SourceKind::Flatpak
                && c.raw_id.eq_ignore_ascii_case(&fp.app_id)
                && c.scope == fp.scope
        });
        if !already {
            let short_commit: String = fp.commit.chars().take(12).collect();
            let trust_in = ProvenanceInput {
                source_kind: Some(SourceKind::Flatpak),
                origin: &fp.origin,
                has_public_manifest: fp.origin == "flathub" || fp.origin == "fedora",
                ..Default::default()
            };
            let (trust_tier, _) = boreal_core::classify_provenance(&trust_in);
            let pkg_key = (
                SourceKind::Flatpak,
                fp.origin.clone(),
                fp.app_id.clone(),
                fp.scope,
            );
            extra_pkg_meta.insert(
                pkg_key,
                ExtraPkgMeta {
                    arch: fp.arch.clone(),
                    install_bytes: fp.install_bytes as i64,
                    download_bytes: 0,
                    flatpak_runtime: fp.runtime.clone(),
                    flatpak_eol: fp.eol.clone(),
                    binary_paths: installed_flatpak_binary_entries(fp_backend.paths(), fp, &[]),
                    source_rpm: None,
                    build_time: 0,
                    install_time: 0,
                },
            );
            candidates.push(SourceCandidate {
                raw_id: fp.app_id.clone(),
                pkg_name: fp.app_id.clone(),
                source_kind: SourceKind::Flatpak,
                origin: fp.origin.clone(),
                scope: fp.scope,
                branch: fp.branch.clone(),
                ref_string: format!("app/{}/{}/{}", fp.app_id, fp.arch, fp.branch),
                app_kind: AppKind::Desktop,
                display_name: fp
                    .app_id
                    .rsplit('.')
                    .next()
                    .unwrap_or(&fp.app_id)
                    .to_string(),
                summary: format!("Installed Flatpak from {}", fp.origin),
                trust_tier,
                is_installed: true,
                installed_evr: Some(short_commit),
                ..Default::default()
            });
        }
    }

    // Add curated CLI overlay entries (linking to installed RPMs + binaries!)
    for cli in &cli_overlay {
        let rpm_hit = installed_rpm_by_name
            .get(&cli.rpm.to_ascii_lowercase())
            .copied();
        let is_installed = rpm_hit.is_some()
            || cli
                .binaries
                .iter()
                .any(|b| Path::new("/usr/bin").join(b).is_file());
        let installed_evr = rpm_hit.map(|p| {
            if !p.evr.is_empty() {
                p.evr.clone()
            } else {
                format!("{}-{}", p.version, p.release)
            }
        });
        let OverlayProvenance {
            origin,
            trust_tier,
            is_verified,
            verify_method,
            verify_detail,
        } = overlay_provenance(rpm_hit.map(|p| p.from_repo_id.as_deref().unwrap_or("")));

        let mut binary_paths: Vec<(String, String)> = cli
            .binaries
            .iter()
            .map(|b| (b.clone(), format!("/usr/bin/{b}")))
            .filter(|(_, path)| Path::new(path).is_file())
            .collect();
        if let Some(p) = rpm_hit {
            for (bn, bp) in p.binary_names.iter().zip(p.binary_paths.iter()) {
                if Path::new(bp).is_file()
                    && !binary_paths.iter().any(|(existing, _)| existing == bn)
                {
                    binary_paths.push((bn.clone(), bp.clone()));
                }
            }
        }

        extra_pkg_meta.insert(
            (
                SourceKind::Rpm,
                origin.clone(),
                cli.rpm.clone(),
                InstallScope::System,
            ),
            ExtraPkgMeta {
                arch: rpm_hit
                    .map(|p| p.arch.clone())
                    .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
                install_bytes: rpm_hit.map(|p| p.install_size as i64).unwrap_or(0),
                download_bytes: rpm_hit.map(|p| p.download_size as i64).unwrap_or(0),
                flatpak_runtime: None,
                flatpak_eol: None,
                binary_paths,
                source_rpm: rpm_hit.and_then(|p| p.source_rpm.clone()),
                build_time: rpm_hit.map(|p| p.build_time).unwrap_or(0),
                install_time: rpm_hit.map(|p| p.install_time).unwrap_or(0),
            },
        );

        let desc = cli
            .example
            .as_deref()
            .map(|ex| format!("{}\n\nExample:\n```sh\n{ex}\n```", cli.summary));

        candidates.push(SourceCandidate {
            raw_id: format!("cli:{}", cli.rpm),
            pkg_name: cli.rpm.clone(),
            source_kind: SourceKind::Rpm,
            origin,
            scope: InstallScope::System,
            branch: String::new(),
            ref_string: cli.rpm.clone(),
            app_kind: AppKind::CliCurated,
            display_name: cli.name.clone(),
            summary: cli.summary.clone(),
            description_md: desc,
            homepage_url: cli.homepage.clone(),
            license_spdx: rpm_hit
                .and_then(|p| p.license.clone())
                .filter(|l| !l.trim().is_empty())
                .or_else(|| Some("MIT".to_string())),
            is_foss: true,
            trust_tier,
            is_verified,
            verify_method,
            verify_detail,
            is_installed,
            installed_evr,
            available_evr: None,
            categories: cli.categories.clone(),
            keywords: cli.tags.clone(),
            binaries: cli.binaries.clone(),
            popularity_score: f64::from(10u8.saturating_sub(cli.pop_tier.min(9))) * 25.0,
            ..Default::default()
        });

        // Also add Homebrew source candidate when declared in overlay and Homebrew is installed
        if homebrew_installed()
            && let Some(brew_name) = &cli.homebrew
        {
            let brew_binary_paths: Vec<(String, String)> = cli
                .binaries
                .iter()
                .map(|b| (b.clone(), format!("/home/linuxbrew/.linuxbrew/bin/{b}")))
                .filter(|(_, path)| Path::new(path).is_file())
                .collect();
            extra_pkg_meta.insert(
                (
                    SourceKind::Homebrew,
                    "homebrew".to_string(),
                    brew_name.clone(),
                    InstallScope::User,
                ),
                ExtraPkgMeta {
                    arch: std::env::consts::ARCH.to_string(),
                    install_bytes: 0,
                    download_bytes: 0,
                    flatpak_runtime: None,
                    flatpak_eol: None,
                    binary_paths: brew_binary_paths,
                    source_rpm: None,
                    build_time: 0,
                    install_time: 0,
                },
            );
            candidates.push(SourceCandidate {
                raw_id: format!("cli:{}", cli.rpm),
                pkg_name: brew_name.clone(),
                source_kind: SourceKind::Homebrew,
                origin: "homebrew".to_string(),
                scope: InstallScope::User,
                branch: String::new(),
                ref_string: brew_name.clone(),
                app_kind: AppKind::CliCurated,
                display_name: cli.name.clone(),
                summary: cli.summary.clone(),
                homepage_url: cli.homepage.clone(),
                license_spdx: Some("MIT".to_string()),
                is_foss: true,
                trust_tier: boreal_core::TrustTier::Tier3CommunityPackaged,
                binaries: cli.binaries.clone(),
                categories: cli.categories.clone(),
                keywords: cli.tags.clone(),
                ..Default::default()
            });
        }
    }

    // Deduplicate & merge across all sources
    let merged = merger.merge(candidates);

    // Stage into CatalogBuilder and atomically swap catalog.current!
    let mut builder = CatalogBuilder::begin(paths)?;
    builder.set_meta("synced_at", &now.to_string())?;
    builder.set_meta("locale", locale.primary_tag())?;
    builder.set_meta("host_mode", &format!("{:?}", host.mode))?;
    builder.set_meta("engine_version", CATALOG_ENGINE_VERSION)?;

    let mut apps_written = 0usize;
    let mut packages_written = 0usize;
    let mut binaries_written = 0usize;
    let mut seen_canonical_ids: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(merged.len());
    let mut seen_pkg_keys: BTreeMap<(String, String, String, String, String, String), i64> =
        BTreeMap::new();

    for m in &merged {
        if !seen_canonical_ids.insert(m.canonical_id.clone()) {
            continue;
        }
        let app_rec = AppRecord {
            app_id: 0,
            canonical_id: m.canonical_id.clone(),
            app_kind: m.app_kind,
            display_name: m.display_name.clone(),
            name_norm: normalize_search_key(&m.display_name),
            name_en: m.display_name.clone(),
            summary: m.summary.clone(),
            summary_en: m.summary.clone(),
            description_md: m.description_md.clone(),
            developer_name: m.developer_name.clone(),
            homepage_url: m.homepage_url.clone(),
            vcs_url: m.vcs_url.clone(),
            bugtracker_url: m.bugtracker_url.clone(),
            license_spdx: m.license_spdx.clone(),
            is_foss: m.is_foss,
            trust_tier: m.trust_tier,
            is_verified: m.is_verified,
            verify_method: m.verify_method.clone(),
            verify_detail: m.verify_detail.clone(),
            source_mask: m.source_mask,
            installed_mask: m.installed_mask,
            has_update: m.has_update,
            has_security_update: false,
            icon_local_path: m.icon_local_path.clone(),
            icon_remote_url: m.icon_remote_url.clone(),
            accent_color_hex: m.accent_color_hex.clone(),
            screenshots: m.screenshots.clone(),
            categories: m.categories.clone(),
            keywords: m.keywords.clone(),
            oars_rating_json: None,
            popularity_score: m.popularity_score,
            desktop_id: m.desktop_id.clone(),
            aliases: m.aliases.clone(),
            updated_at: now,
        };
        let app_id = builder.insert_app(&app_rec)?;
        apps_written += 1;

        for rc in &m.sources {
            let c = &rc.candidate;
            let pkg_name = if c.pkg_name.is_empty() {
                m.canonical_id.clone()
            } else {
                c.pkg_name.clone()
            };
            let meta =
                extra_pkg_meta.get(&(c.source_kind, c.origin.clone(), pkg_name.clone(), c.scope));
            let arch = meta
                .map(|em| em.arch.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| std::env::consts::ARCH.to_string());

            let unique_key = (
                c.source_kind.as_str().to_string(),
                c.origin.clone(),
                pkg_name.clone(),
                arch.clone(),
                c.scope.as_str().to_string(),
                c.branch.clone(),
            );
            if seen_pkg_keys.contains_key(&unique_key) {
                continue;
            }

            let pkg_rec = PackageRecord {
                package_id: 0,
                app_id,
                source_kind: c.source_kind,
                origin: c.origin.clone(),
                pkg_name: pkg_name.clone(),
                pkg_name_norm: normalize_search_key(&pkg_name),
                arch,
                scope: c.scope,
                branch: c.branch.clone(),
                ref_string: c.ref_string.clone(),
                is_installed: c.is_installed,
                installed_evr: c.installed_evr.clone(),
                available_evr: c.available_evr.clone(),
                has_update: c.has_update,
                install_reason: if c.is_installed {
                    "user".to_string()
                } else {
                    "available".to_string()
                },
                download_bytes: meta.map(|em| em.download_bytes).unwrap_or(0),
                install_bytes: meta.map(|em| em.install_bytes).unwrap_or(0),
                license_spdx: c.license_spdx.clone(),
                summary: c.summary.clone(),
                homepage_url: c.homepage_url.clone(),
                source_rpm: meta.and_then(|em| em.source_rpm.clone()),
                comps_group: None,
                flatpak_runtime: meta.and_then(|em| em.flatpak_runtime.clone()),
                flatpak_eol: meta.and_then(|em| em.flatpak_eol.clone()),
                build_time: meta.map(|em| em.build_time).unwrap_or(0),
                install_time: meta.map(|em| em.install_time).unwrap_or(0),
                provenance_json: None,
            };

            let pkg_id = builder.insert_package(&pkg_rec)?;
            seen_pkg_keys.insert(unique_key, pkg_id);
            packages_written += 1;

            // Insert binaries from candidate + streamed RPM metadata (only real host paths)
            let mut bin_inserted = false;
            if let Some(em) = meta {
                for (idx, (bn, bp)) in em.binary_paths.iter().enumerate() {
                    if !Path::new(bp).is_file() {
                        continue;
                    }
                    builder.insert_binary(&BinaryRecord {
                        bin_name: bn.clone(),
                        full_path: bp.clone(),
                        package_id: pkg_id,
                        app_id,
                        is_primary: idx == 0,
                    })?;
                    binaries_written += 1;
                    bin_inserted = true;
                }
            }
            if !bin_inserted && !matches!(c.source_kind, SourceKind::Flatpak | SourceKind::Homebrew)
            {
                for (idx, bn) in c.binaries.iter().enumerate() {
                    let full_path = format!("/usr/bin/{bn}");
                    if !Path::new(&full_path).is_file() {
                        continue;
                    }
                    builder.insert_binary(&BinaryRecord {
                        bin_name: bn.clone(),
                        full_path,
                        package_id: pkg_id,
                        app_id,
                        is_primary: idx == 0,
                    })?;
                    binaries_written += 1;
                }
            }

            // Populate live permissions for installed Flatpaks, and cached remote metadata
            // permissions for non-installed Flatpaks.
            if c.source_kind == SourceKind::Flatpak {
                let mut handled = false;
                if c.is_installed
                    && let Ok(eff) = fp_backend.get_effective_permissions(&pkg_name)
                {
                    for perm in &eff.entries {
                        let _ = builder.insert_permission(app_id, Some(pkg_id), perm);
                    }
                    handled = true;
                }
                if !handled
                    && let Some(entries) = flatpak_remote_perms
                        .get(&(c.origin.to_ascii_lowercase(), pkg_name.to_ascii_lowercase()))
                {
                    for perm in entries {
                        let _ = builder.insert_permission(app_id, Some(pkg_id), perm);
                    }
                }
            }
        }

        // Compute & store machine-detected anti-features on the primary source
        if let Some(primary_rc) = m.sources.get(m.primary_source_index) {
            let pc = &primary_rc.candidate;
            let meta = extra_pkg_meta.get(&(
                pc.source_kind,
                pc.origin.clone(),
                pc.pkg_name.clone(),
                pc.scope,
            ));
            let trust = assess_trust(&TrustInput {
                source_kind: pc.source_kind,
                app_kind: m.app_kind,
                provenance: ProvenanceInput {
                    source_kind: Some(pc.source_kind),
                    origin: &pc.origin,
                    license_spdx: pc.license_spdx.as_deref(),
                    signed_by_fedora_key: pc.source_kind == SourceKind::Rpm
                        && is_fedora_official_rpm_origin(&pc.origin),
                    is_gpg_signed: true,
                    flathub_verified: pc.is_verified && pc.origin == "flathub",
                    flathub_verify_method: pc.verify_method.as_deref(),
                    flathub_verify_detail: pc.verify_detail.as_deref(),
                    has_public_manifest: true,
                    has_build_log_url: true,
                    has_proprietary_tag: !pc.is_foss,
                    ..Default::default()
                },
                static_perms: &[],
                portals: &[],
                anti_features: AntiFeatureInput {
                    source_kind: Some(pc.source_kind),
                    license_spdx: pc.license_spdx.as_deref(),
                    flatpak_eol: meta.and_then(|em| em.flatpak_eol.as_deref()),
                    has_security_update: false,
                    cve_ids: &[],
                    has_proprietary_tag: !pc.is_foss,
                    ..Default::default()
                },
                wayland: WaylandFitInput {
                    app_kind: Some(m.app_kind),
                    ..Default::default()
                },
                has_root_install_scripts: false,
            });
            for af in &trust.anti_features {
                let _ = builder.insert_anti_feature(app_id, None, af, now);
            }
        }
    }

    // Record sync_state for each discovered AppStream source
    let count_map: HashMap<&str, usize> = loaded
        .source_counts
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    for src in &discovered {
        let (mtime_ns, file_size, blake3_hex) = src
            .fingerprint
            .as_ref()
            .map(|fp| (fp.mtime_ns, fp.file_size as i64, fp.blake3_hex.clone()))
            .unwrap_or((0, 0, String::new()));
        builder.insert_sync_state(&SyncStateRecord {
            source_id: src.source_id.clone(),
            source_kind: src.source_kind.as_str().to_string(),
            path_or_uri: src.xml_path.display().to_string(),
            mtime_ns,
            file_size,
            blake3_hex,
            etag: None,
            locale_tag: locale.primary_tag().to_string(),
            item_count: count_map.get(src.source_id.as_str()).copied().unwrap_or(0) as i64,
            last_synced_at: now,
            status: "ok".to_string(),
            error_msg: None,
        })?;
    }

    let swap = builder.finish()?;

    Ok(SyncReport {
        engine: "boreal-builtin".to_string(),
        generation: swap.generation,
        db_path: swap.db_path.display().to_string(),
        sources_discovered: discovered.len(),
        components_parsed: loaded.components.len(),
        cli_overlay_entries: cli_overlay.len(),
        installed_flatpaks: installed_flatpaks.len(),
        rpm_packages_indexed: rpm_packages.len(),
        apps_written,
        packages_written,
        binaries_written,
        duration_ms: started.elapsed().as_millis() as u64,
        warnings,
    })
}

struct ExtraPkgMeta {
    arch: String,
    install_bytes: i64,
    download_bytes: i64,
    flatpak_runtime: Option<String>,
    flatpak_eol: Option<String>,
    binary_paths: Vec<(String, String)>,
    source_rpm: Option<String>,
    build_time: i64,
    install_time: i64,
}

#[allow(clippy::too_many_arguments)]
fn component_to_candidate(
    comp: &AppStreamComponent,
    icon_dirs: &[PathBuf],
    installed_fp_map: &HashMap<(String, InstallScope), InstalledFlatpakRef>,
    installed_fp_by_id: &HashMap<String, InstalledFlatpakRef>,
    installed_rpm_by_name: &HashMap<String, &StreamedRpmPackage>,
    fp_paths: &FlatpakPaths,
    extra_pkg_meta: &mut HashMap<(SourceKind, String, String, InstallScope), ExtraPkgMeta>,
) -> SourceCandidate {
    let raw_id = comp.canonical_id().to_string();
    let pkg_name = match comp.source_kind {
        SourceKind::Flatpak => comp
            .bundle
            .as_ref()
            .and_then(|b| b.ref_string.split('/').nth(1))
            .map(str::to_string)
            .unwrap_or_else(|| raw_id.clone()),
        _ => comp
            .pkgnames
            .first()
            .cloned()
            .unwrap_or_else(|| raw_id.clone()),
    };

    let branch = comp
        .bundle
        .as_ref()
        .and_then(|b| b.ref_string.split('/').nth(3))
        .unwrap_or_default()
        .to_string();
    let ref_string = comp
        .bundle
        .as_ref()
        .map(|b| b.ref_string.clone())
        .unwrap_or_else(|| pkg_name.clone());

    let latest_version = comp.releases.first().map(|r| r.version.clone());
    let tags = comp.flatpak_tags();
    let has_proprietary_tag = tags.iter().any(|t| t.eq_ignore_ascii_case("proprietary"));

    let foss =
        !has_proprietary_tag
            && comp.project_license.as_deref().map(is_foss_spdx).unwrap_or(
                comp.source_kind == SourceKind::Rpm && comp.origin.starts_with("fedora"),
            );

    let verify_method = comp.flathub_verification_method().map(str::to_string);
    let verify_detail = comp
        .flathub_verification_website()
        .or_else(|| comp.flathub_verification_login_name())
        .map(str::to_string);

    let prov_in = ProvenanceInput {
        source_kind: Some(comp.source_kind),
        origin: &comp.origin,
        license_spdx: comp.project_license.as_deref(),
        is_gpg_signed: true,
        signed_by_fedora_key: comp.source_kind == SourceKind::Rpm
            && is_fedora_official_rpm_origin(&comp.origin),
        flathub_verified: comp.is_flathub_verified(),
        flathub_verify_method: verify_method.as_deref(),
        flathub_verify_detail: verify_detail.as_deref(),
        has_build_log_url: comp.flathub_build_log_url().is_some(),
        has_public_manifest: comp.flathub_manifest().is_some()
            || comp.origin == "flathub"
            || comp.origin == "fedora",
        flathub_direct_upload: comp.flathub_direct_upload(),
        has_proprietary_tag,
        has_closed_extra_data: false,
        is_fedora_third_party_vendor: false,
        has_cosign_or_gh_attestation: false,
        is_community_gpg_repo: false,
    };
    let (trust_tier, _) = boreal_core::classify_provenance(&prov_in);
    let is_verified = comp.is_flathub_verified()
        || (comp.source_kind == SourceKind::Rpm && is_fedora_official_rpm_origin(&comp.origin))
        || (comp.source_kind == SourceKind::Flatpak && comp.origin == "fedora");

    // Check installed state
    let (is_installed, installed_evr, meta) = match comp.source_kind {
        SourceKind::Flatpak => {
            let hit = installed_fp_map
                .get(&(pkg_name.clone(), comp.scope))
                .or_else(|| installed_fp_by_id.get(&pkg_name.to_ascii_lowercase()));
            if let Some(fp) = hit {
                let short_commit: String = fp.commit.chars().take(12).collect();
                (
                    true,
                    Some(latest_version.clone().unwrap_or(short_commit)),
                    ExtraPkgMeta {
                        arch: fp.arch.clone(),
                        install_bytes: fp.install_bytes as i64,
                        download_bytes: 0,
                        flatpak_runtime: fp
                            .runtime
                            .clone()
                            .or_else(|| comp.bundle.as_ref().and_then(|b| b.runtime.clone())),
                        flatpak_eol: fp.eol.clone(),
                        binary_paths: installed_flatpak_binary_entries(
                            fp_paths,
                            fp,
                            &comp.provides.binaries,
                        ),
                        source_rpm: None,
                        build_time: 0,
                        install_time: 0,
                    },
                )
            } else {
                (
                    false,
                    None,
                    ExtraPkgMeta {
                        arch: std::env::consts::ARCH.to_string(),
                        install_bytes: 0,
                        download_bytes: 0,
                        flatpak_runtime: comp.bundle.as_ref().and_then(|b| b.runtime.clone()),
                        flatpak_eol: None,
                        binary_paths: Vec::new(),
                        source_rpm: None,
                        build_time: 0,
                        install_time: 0,
                    },
                )
            }
        }
        SourceKind::Rpm => {
            let hit = installed_rpm_by_name
                .get(&pkg_name.to_ascii_lowercase())
                .copied();
            if let Some(rpm) = hit {
                let evr = if !rpm.evr.is_empty() {
                    rpm.evr.clone()
                } else {
                    format!("{}-{}", rpm.version, rpm.release)
                };
                let binary_paths = rpm
                    .binary_names
                    .iter()
                    .cloned()
                    .zip(rpm.binary_paths.iter().cloned())
                    .filter(|(_, bp)| Path::new(bp).is_file())
                    .collect();
                (
                    true,
                    Some(evr),
                    ExtraPkgMeta {
                        arch: rpm.arch.clone(),
                        install_bytes: rpm.install_size as i64,
                        download_bytes: rpm.download_size as i64,
                        flatpak_runtime: None,
                        flatpak_eol: None,
                        binary_paths,
                        source_rpm: rpm.source_rpm.clone(),
                        build_time: rpm.build_time,
                        install_time: rpm.install_time,
                    },
                )
            } else {
                let binary_paths = comp
                    .provides
                    .binaries
                    .iter()
                    .map(|b| (b.clone(), format!("/usr/bin/{b}")))
                    .filter(|(_, bp)| Path::new(bp).is_file())
                    .collect();
                (
                    false,
                    None,
                    ExtraPkgMeta {
                        arch: std::env::consts::ARCH.to_string(),
                        install_bytes: 0,
                        download_bytes: 0,
                        flatpak_runtime: None,
                        flatpak_eol: None,
                        binary_paths,
                        source_rpm: None,
                        build_time: 0,
                        install_time: 0,
                    },
                )
            }
        }
        _ => (
            false,
            None,
            ExtraPkgMeta {
                arch: std::env::consts::ARCH.to_string(),
                install_bytes: 0,
                download_bytes: 0,
                flatpak_runtime: None,
                flatpak_eol: None,
                binary_paths: Vec::new(),
                source_rpm: None,
                build_time: 0,
                install_time: 0,
            },
        ),
    };

    extra_pkg_meta.insert(
        (
            comp.source_kind,
            comp.origin.clone(),
            pkg_name.clone(),
            comp.scope,
        ),
        meta,
    );

    let icon_local_path = comp
        .resolve_best_icon_path(icon_dirs)
        .map(|p| p.display().to_string());
    let icon_remote_url = comp.best_remote_icon_url().map(str::to_string);

    let mut pop = 10.0;
    if comp.is_featured() {
        pop += 60.0;
    }
    if comp.is_popular() {
        pop += 40.0;
    }
    if is_verified {
        pop += 20.0;
    }

    SourceCandidate {
        raw_id,
        pkg_name,
        source_kind: comp.source_kind,
        origin: comp.origin.clone(),
        scope: comp.scope,
        branch,
        ref_string,
        app_kind: comp.kind,
        display_name: if comp.name.is_empty() {
            strip_desktop_suffix(&comp.id).to_string()
        } else {
            comp.name.clone()
        },
        summary: comp.summary.clone(),
        description_md: comp.description_md.clone(),
        developer_name: comp.developer_name.clone(),
        homepage_url: comp.urls.homepage.clone(),
        vcs_url: comp.urls.vcs_browser.clone(),
        bugtracker_url: comp.urls.bugtracker.clone(),
        license_spdx: comp.project_license.clone(),
        is_foss: foss,
        trust_tier,
        is_verified,
        verify_method,
        verify_detail,
        is_installed,
        installed_evr,
        available_evr: latest_version,
        has_update: false,
        icon_local_path,
        icon_remote_url,
        accent_color_hex: comp.accent_color_hex(),
        screenshots: comp.screenshots.clone(),
        categories: comp.categories.clone(),
        keywords: comp.keywords.clone(),
        desktop_id: comp.desktop_id().map(str::to_string),
        replaces: comp.replaces.clone(),
        provides_ids: comp.provides.ids.clone(),
        binaries: comp.provides.binaries.clone(),
        popularity_score: pop,
    }
}

/// Locate curated Boreal data files (`cli-overlay.json`, `id-equivalences.json`) cleanly.
pub fn find_data_file(explicit_dir: Option<&Path>, filename: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = explicit_dir {
        candidates.push(dir.join(filename));
        candidates.push(dir.join(format!("{filename}.zst")));
    }
    if let Ok(env_dir) = std::env::var("BOREAL_DATA_DIR") {
        let p = PathBuf::from(env_dir);
        candidates.push(p.join(filename));
        candidates.push(p.join(format!("{filename}.zst")));
    }
    for base in [
        PathBuf::from("/usr/share/boreal"),
        PathBuf::from("/usr/local/share/boreal"),
        PathBuf::from("data"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data"),
    ] {
        candidates.push(base.join(filename));
        candidates.push(base.join(format!("{filename}.zst")));
    }

    candidates.into_iter().find(|p| p.is_file())
}

/// Helper to build a default `PermissionEntry` for display/assessment fallback.
#[allow(dead_code)]
pub fn default_rpm_permission() -> PermissionEntry {
    PermissionEntry {
        perm_category: "host".to_string(),
        perm_target: "unsandboxed".to_string(),
        access_mode: "allow".to_string(),
        risk_tier: "host".to_string(),
        is_overridden: false,
        source: "rpm_unsandboxed".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_backends::FlatpakPaths;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "boreal-sync-test-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_installed_ref(
        root: &Path,
        kind: &str,
        id: &str,
        arch: &str,
        branch: &str,
        metadata: &str,
    ) {
        let commit = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let branch_dir = root.join(kind).join(id).join(arch).join(branch);
        let commit_dir = branch_dir.join(commit);
        std::fs::create_dir_all(&commit_dir).unwrap();
        std::fs::write(commit_dir.join("metadata"), metadata).unwrap();
        std::os::unix::fs::symlink(commit, branch_dir.join("active")).unwrap();
    }

    #[test]
    fn installed_flatpak_ref_count_matches_builtin_semantics() {
        let tmp = TestTempDir::new("flatpak-count");
        let fp_paths = FlatpakPaths::from_root(&tmp.path);

        assert_eq!(
            installed_flatpak_ref_count(&FlatpakBackend::with_paths(fp_paths.clone())),
            0
        );

        write_installed_ref(
            &fp_paths.user_root,
            "app",
            "org.example.One",
            "x86_64",
            "stable",
            "[Application]\nname=org.example.One\n",
        );
        write_installed_ref(
            &fp_paths.system_root,
            "app",
            "org.example.Two",
            "x86_64",
            "stable",
            "[Application]\nname=org.example.Two\n",
        );
        // Runtimes are excluded, matching `run_builtin_sync`'s `list_installed_refs(false)`.
        write_installed_ref(
            &fp_paths.system_root,
            "runtime",
            "org.freedesktop.Platform",
            "x86_64",
            "24.08",
            "[Runtime]\nname=org.freedesktop.Platform\n",
        );

        let backend = FlatpakBackend::with_paths(fp_paths);
        assert_eq!(installed_flatpak_ref_count(&backend), 2);
        assert_eq!(backend.list_installed_refs(true).unwrap().len(), 3);
    }
}
