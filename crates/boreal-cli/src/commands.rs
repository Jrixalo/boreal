// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete CLI command implementations wired to `boreal-core`, `boreal-appstream`,
//! and `boreal-backends`.

use crate::cli::*;
use crate::format::*;
use crate::sync::{SyncOptions, run_sync};
use crate::tui;
use anyhow::{Context, Result, anyhow, bail};
use boreal_backends::appimage::compute_file_sha256;
use boreal_backends::dnf5::{
    DNF5_BUS_NAME, DNF5_IFACE_GOAL, DNF5_IFACE_RPM, OpenSessionOptions, SafeDnfConfigKey,
};
use boreal_backends::host::{
    check_rpm_backend_available, dnf5_cli_available, host_is_fedora_family,
};
use boreal_backends::{
    AppImageBackend, AppImageIntegrateOptions, AtomicBackend, BackendBase, CatalogBackend,
    CoexistenceBackupEntry, CoexistenceBackupStore, CoexistenceManager, CoexistenceStatus,
    DevToolBackend, DevToolsBackend, Dnf5Backend, FirmwareBackend, FlatpakBackend, FwupdBackend,
    HistoryEntry, HostProbe, InstalledFlatpakRef, LocalAppImageBackend, MigrationExecOptions,
    OsDeploymentBackend, PermissionOverrideDiff, PlanFailure, RepoDescriptor, ResolvedPlan,
    SolverRemediation, TransactionBackend, TwoLaneClassifier, TwoLanePlan, TxOperation, TxRequest,
    UndoFeasibility, UpdateItem,
};
use boreal_core::blueprint::{
    BlueprintError, BlueprintOrigin, LiveAppState, LiveSystemState, audit_drift, from_yaml,
    to_yaml, validate_blueprint,
};
use boreal_core::{
    AntiFeature, AntiFeatureInput, AppKind, AppRecord, AutoMaskRecord, BinaryRecord, Blueprint,
    BlueprintApp, BlueprintAppImage, BlueprintCliTool, BlueprintPermissions, BlueprintProfile,
    BorealPaths, CatalogDb, CatalogStats, ConfinementTier, HostMode, HostProfile, IdentityMerger,
    InstallScope, LayoutProbe, PackageRecord, PermissionEntry, ProvenanceInput, SearchEngine,
    SearchFilters, SourceKind, SourcePolicyProfile, StateDb, SystemSnapshotSupport,
    TrustAssessment, TrustInput, TrustTier, TxRecord, UpdateLane, UserPinRecord, WaylandFitInput,
    assess_trust, source_bits,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;
use std::time::Duration;
use zbus::zvariant::{OwnedValue, Value};

/// Resolve `BorealPaths` honoring optional `--root <PATH>`.
pub fn resolve_paths(cli: &Cli) -> BorealPaths {
    match &cli.root {
        Some(root) => BorealPaths::from_root(root),
        None => BorealPaths::resolve(),
    }
}

/// Dispatch any parsed `Cli` subcommand and return its scriptable [`BorealExitCode`].
pub async fn dispatch(cli: &Cli) -> Result<BorealExitCode> {
    let paths = resolve_paths(cli);
    let palette = Palette::new(cli.no_color);

    match &cli.command {
        Command::Search(args) => cmd_search(cli, &paths, &palette, args),
        Command::Info(args) => cmd_info(cli, &paths, &palette, args),
        Command::Sources(args) => cmd_sources(cli, &paths, &palette, args),
        Command::Trust(args) => cmd_trust(cli, &paths, &palette, args),
        Command::Install(args) => cmd_install(cli, &paths, &palette, args).await,
        Command::Remove(args) => cmd_remove(cli, &paths, &palette, args).await,
        Command::Migrate(args) => cmd_migrate(cli, &paths, &palette, args).await,
        Command::Sideload(args) => cmd_sideload(cli, &paths, &palette, args).await,
        Command::Update(args) => cmd_update(cli, &paths, &palette, args).await,
        Command::Pin(args) => cmd_pin(cli, &paths, &palette, args),
        Command::Unpin(args) => cmd_unpin(cli, &paths, &palette, args),
        Command::Skip(args) => cmd_skip(cli, &paths, &palette, args),
        Command::Soak(args) => cmd_soak(cli, &paths, &palette, args),
        Command::Perms(args) => cmd_perms(cli, &palette, args),
        Command::Snapshot(args) => cmd_snapshot(cli, &palette, args),
        Command::Rollback(args) => cmd_rollback(cli, &paths, &palette, args).await,
        Command::Storage(_) => cmd_storage(cli, &paths, &palette).await,
        Command::Clean(args) => cmd_clean(cli, &paths, &palette, args).await,
        Command::History(args) => cmd_history(cli, &paths, &palette, args).await,
        Command::Undo(args) => cmd_undo(cli, &paths, &palette, args).await,
        Command::Blueprint(args) => cmd_blueprint(cli, &paths, &palette, args).await,
        Command::Doctor => cmd_doctor(cli, &paths, &palette).await,
        Command::Status(args) => cmd_status(cli, &paths, &palette, args).await,
        Command::Coexistence(args) => cmd_coexistence(cli, &paths, &palette, args).await,
        Command::Sync(args) => cmd_sync(cli, &paths, &palette, args).await,
        Command::Legal(args) => cmd_legal(cli, &palette, args),
        Command::License => cmd_license(cli, &palette),
        Command::Licenses(args) => cmd_licenses(cli, &palette, args),
        Command::Privacy(args) => cmd_privacy(cli, &paths, &palette, args),
        Command::Github(args) => cmd_github(cli, &paths, &palette, args),
        Command::Tui(args) => {
            tui::run_tui(paths, args.tab).await?;
            Ok(BorealExitCode::Success)
        }
    }
}

// ============================================================================
// Shared Catalog Resolution & Trust Assessment Helpers
// ============================================================================

pub struct ResolvedAppBundle {
    pub app: AppRecord,
    pub packages: Vec<PackageRecord>,
    pub binaries: Vec<BinaryRecord>,
    pub permissions: Vec<PermissionEntry>,
    pub anti_features: Vec<AntiFeature>,
    pub trust: TrustAssessment,
}

fn open_catalog_or_hint(paths: &BorealPaths) -> Result<CatalogDb> {
    CatalogDb::open_current(paths).map_err(|e| {
        anyhow!(
            "catalog database unavailable ({e}). Run `boreal sync` (or `boreal sync --local-only`) to index your local Fedora & Flatpak catalogs."
        )
    })
}

/// Resolve an app by exact canonical ID, curated alias, binary name, or package name.
pub fn resolve_app_bundle(db: &CatalogDb, query: &str) -> Result<ResolvedAppBundle> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        bail!("application identifier must not be empty");
    }

    let app = if let Some(exact) = db.get_app_by_canonical_id(trimmed)? {
        exact
    } else {
        let merger = IdentityMerger::new(SourcePolicyProfile::FedoraBalanced);
        let canon = merger.canonicalize_id(trimmed);
        if let Some(mapped) = db.get_app_by_canonical_id(&canon)? {
            mapped
        } else {
            let engine = SearchEngine::new();
            let filters = SearchFilters {
                include_libraries: true,
                limit: 10,
                ..Default::default()
            };
            let hits = engine.search(db, trimmed, &filters)?;
            let best = hits
                .iter()
                .find(|h| {
                    h.canonical_id.eq_ignore_ascii_case(trimmed)
                        || h.display_name.eq_ignore_ascii_case(trimmed)
                        || h.matched_binary
                            .as_deref()
                            .is_some_and(|b| b.eq_ignore_ascii_case(trimmed))
                })
                .or_else(|| hits.first())
                .ok_or_else(|| anyhow!("no application found matching '{trimmed}'"))?;
            db.get_app_by_id(best.app_id)?
                .ok_or_else(|| anyhow!("app_id {} missing from catalog", best.app_id))?
        }
    };

    hydrate_app_bundle(db, app)
}

pub fn hydrate_app_bundle(db: &CatalogDb, app: AppRecord) -> Result<ResolvedAppBundle> {
    let packages = db.get_packages_for_app(app.app_id)?;
    let binaries = db.get_binaries_for_app(app.app_id)?;
    let permissions = db.get_permissions_for_app(app.app_id)?;
    let anti_features = db.get_anti_features_for_app(app.app_id)?;
    let trust = assess_bundle_trust(&app, &packages, &permissions, &anti_features);
    Ok(ResolvedAppBundle {
        app,
        packages,
        binaries,
        permissions,
        anti_features,
        trust,
    })
}

pub fn assess_bundle_trust(
    app: &AppRecord,
    packages: &[PackageRecord],
    permissions: &[PermissionEntry],
    stored_af: &[AntiFeature],
) -> TrustAssessment {
    let primary_pkg = packages
        .iter()
        .find(|p| p.is_installed)
        .or_else(|| packages.first());
    let (source_kind, origin) = match primary_pkg {
        Some(pkg) => (pkg.source_kind, pkg.origin.as_str()),
        None => {
            if (app.source_mask & source_bits::FLATPAK_FLATHUB) != 0 {
                (SourceKind::Flatpak, "flathub")
            } else if (app.source_mask & source_bits::FLATPAK_FEDORA_OCI) != 0 {
                (SourceKind::Flatpak, "fedora")
            } else if (app.source_mask & source_bits::RPM_FEDORA) != 0 {
                (SourceKind::Rpm, "fedora")
            } else if (app.source_mask & source_bits::HOMEBREW) != 0 {
                (SourceKind::Homebrew, "homebrew")
            } else if (app.source_mask & source_bits::APPIMAGE) != 0 {
                (SourceKind::AppImage, "local")
            } else {
                (SourceKind::Rpm, "unknown")
            }
        }
    };
    let license = app
        .license_spdx
        .as_deref()
        .or_else(|| primary_pkg.and_then(|p| p.license_spdx.as_deref()));

    let portals: Vec<PermissionEntry> = permissions
        .iter()
        .filter(|p| p.source == "portal_runtime" || p.perm_category == "portal")
        .cloned()
        .collect();
    let static_perms: Vec<PermissionEntry> = permissions
        .iter()
        .filter(|p| p.source != "portal_runtime" && p.perm_category != "portal")
        .cloned()
        .collect();

    let is_fedora_rpm = matches!(
        source_kind,
        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
    ) && matches!(
        origin,
        "fedora" | "updates" | "updates-testing" | "fedora-cisco-openh264" | "@fedora" | "@updates"
    );

    let mut assessment = assess_trust(&TrustInput {
        source_kind,
        app_kind: app.app_kind,
        provenance: ProvenanceInput {
            source_kind: Some(source_kind),
            origin,
            license_spdx: license,
            is_gpg_signed: is_fedora_rpm || source_kind == SourceKind::Flatpak,
            signed_by_fedora_key: is_fedora_rpm,
            flathub_verified: source_kind == SourceKind::Flatpak
                && origin.eq_ignore_ascii_case("flathub")
                && app.is_verified,
            flathub_verify_method: app.verify_method.as_deref(),
            flathub_verify_detail: app.verify_detail.as_deref(),
            has_build_log_url: app.is_verified,
            has_public_manifest: origin.eq_ignore_ascii_case("flathub")
                || origin.eq_ignore_ascii_case("fedora"),
            has_proprietary_tag: !app.is_foss,
            ..Default::default()
        },
        static_perms: &static_perms,
        portals: &portals,
        anti_features: AntiFeatureInput {
            source_kind: Some(source_kind),
            license_spdx: license,
            flatpak_eol: primary_pkg.and_then(|p| p.flatpak_eol.as_deref()),
            has_security_update: app.has_security_update,
            cve_ids: &[],
            has_proprietary_tag: !app.is_foss,
            overlay_anti_features: stored_af,
            ..Default::default()
        },
        wayland: WaylandFitInput {
            app_kind: Some(app.app_kind),
            static_perms: &static_perms,
            ..Default::default()
        },
        has_root_install_scripts: source_kind == SourceKind::Rpm,
    });

    // Preserve any stored catalog anti-features not regenerated dynamically
    for af in stored_af {
        if !assessment.anti_features.iter().any(|e| e.code == af.code) {
            assessment.anti_features.push(af.clone());
        }
    }

    // Honor catalog trust_tier if stricter/more informed than fallback heuristic
    if primary_pkg.is_none() || (app.trust_tier < assessment.provenance && app.is_verified) {
        assessment.provenance = app.trust_tier;
    }

    assessment
}

// ============================================================================
// 1. `search`
// ============================================================================

fn cmd_search(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SearchArgs,
) -> Result<BorealExitCode> {
    let db = open_catalog_or_hint(paths)?;
    let engine = SearchEngine::new();
    let query = args.query.join(" ");
    let filters = SearchFilters {
        verified_only: args.verified,
        strict_sandbox_only: args.strict_sandbox,
        wayland_only: args.wayland,
        foss_only: args.foss,
        zero_anti_features: args.zero_af,
        installed_only: args.installed,
        cli_only: args.cli_only,
        include_libraries: args.include_libraries,
        source_origin: args.source.clone(),
        category: args.category.clone(),
        limit: args.limit,
    };

    let hits = engine.search(&db, &query, &filters)?;

    if cli.json || args.format == SearchOutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(BorealExitCode::Success);
    }
    if cli.yaml {
        emit_if_structured(&hits, false, true)?;
        return Ok(BorealExitCode::Success);
    }

    match args.format {
        SearchOutputFormat::Table => {
            print!("{}", format_search_table(&hits, palette));
        }
        SearchOutputFormat::Rofi => {
            print!("{}", format_search_rofi(&hits));
        }
        SearchOutputFormat::Fuzzel => {
            print!("{}", format_search_fuzzel(&hits));
        }
        SearchOutputFormat::Wofi => {
            print!("{}", format_search_wofi(&hits));
        }
        SearchOutputFormat::Json => unreachable!(),
    }

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 2. `info`
// ============================================================================

#[derive(Serialize)]
struct InfoOutput<'a> {
    app: &'a AppRecord,
    trust: &'a TrustAssessment,
    packages: &'a [PackageRecord],
    binaries: &'a [BinaryRecord],
    permissions: &'a [PermissionEntry],
    anti_features: &'a [AntiFeature],
}

/// Render the `Binaries:` value for `boreal info`, one entry per unique `(bin_name, full_path)`.
pub(crate) fn format_info_binaries(binaries: &[BinaryRecord], palette: &Palette) -> Option<String> {
    if binaries.is_empty() {
        return None;
    }
    let mut seen = BTreeSet::new();
    let bins: Vec<String> = binaries
        .iter()
        .filter(|b| seen.insert((b.bin_name.as_str(), b.full_path.as_str())))
        .map(|b| format!("{} ({})", palette.cyan(&b.bin_name), b.full_path))
        .collect();
    Some(bins.join(", "))
}

fn cmd_info(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &InfoArgs,
) -> Result<BorealExitCode> {
    let db = open_catalog_or_hint(paths)?;
    let bundle = resolve_app_bundle(&db, &args.id)?;

    let out = InfoOutput {
        app: &bundle.app,
        trust: &bundle.trust,
        packages: &bundle.packages,
        binaries: &bundle.binaries,
        permissions: &bundle.permissions,
        anti_features: &bundle.anti_features,
    };
    if emit_if_structured(&out, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    let app = &bundle.app;
    println!(
        "{}  {}",
        palette.bold_cyan(&app.display_name),
        palette.dim(&format!("({})", app.canonical_id))
    );
    if !app.summary.is_empty() {
        println!("{}", app.summary);
    }
    println!();

    // 4-Pillar Trust & Fit strip
    let af_summary = if bundle.trust.anti_features.is_empty() {
        palette.green("0 Anti-Features")
    } else {
        palette.bold_yellow(&format!(
            "{} Anti-Feature(s): {}",
            bundle.trust.anti_features.len(),
            bundle
                .trust
                .anti_features
                .iter()
                .map(|a| a.code.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    };
    println!(
        "{}  {} │ {} │ {} │ {}",
        palette.bold("4-Pillar Trust:"),
        trust_tier_badge(bundle.trust.provenance, palette),
        confinement_badge(bundle.trust.confinement, palette),
        af_summary,
        wayland_badge(bundle.trust.wayland_fit, palette),
    );
    println!("  {}", palette.dim(&bundle.trust.provenance_reason));
    println!();

    // Metadata fields
    println!("{:<14} {}", palette.bold("Kind:"), app.app_kind.as_str());
    if let Some(dev) = &app.developer_name {
        println!("{:<14} {dev}", palette.bold("Developer:"));
    }
    if let Some(lic) = &app.license_spdx {
        let foss_tag = if app.is_foss {
            palette.green("FOSS")
        } else {
            palette.yellow("Non-FOSS")
        };
        println!("{:<14} {lic} ({foss_tag})", palette.bold("License:"));
    }
    if !app.categories.is_empty() {
        println!(
            "{:<14} {}",
            palette.bold("Categories:"),
            app.categories.join(", ")
        );
    }
    if let Some(hp) = &app.homepage_url {
        println!("{:<14} {hp}", palette.bold("Homepage:"));
    }
    if let Some(vcs) = &app.vcs_url {
        println!("{:<14} {vcs}", palette.bold("Source Code:"));
    }
    if let Some(bins) = format_info_binaries(&bundle.binaries, palette) {
        println!("{:<14} {}", palette.bold("Binaries:"), bins);
    }

    if !bundle.packages.is_empty() {
        println!();
        println!("{}", palette.bold("Available Sources:"));
        print!("{}", format_sources_table(&bundle, palette));
    }

    if let Some(desc) = &app.description_md
        && !desc.trim().is_empty()
    {
        println!();
        println!("{}", palette.bold("Description:"));
        for line in desc.lines() {
            println!("  {line}");
        }
    }

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 3. `sources`
// ============================================================================

#[derive(Serialize)]
struct SourceRowDto {
    origin: String,
    source_kind: SourceKind,
    scope: InstallScope,
    pkg_name: String,
    version: String,
    trust_tier: TrustTier,
    confinement: ConfinementTier,
    download_bytes: i64,
    install_bytes: i64,
    is_installed: bool,
    has_update: bool,
}

fn build_source_dtos(bundle: &ResolvedAppBundle) -> Vec<SourceRowDto> {
    bundle
        .packages
        .iter()
        .map(|p| {
            let version = match (&p.installed_evr, &p.available_evr) {
                (Some(i), Some(a)) if i != a => format!("{i} -> {a}"),
                (Some(i), _) => i.clone(),
                (None, Some(a)) => a.clone(),
                (None, None) => {
                    if !p.branch.is_empty() {
                        p.branch.clone()
                    } else {
                        "-".to_string()
                    }
                }
            };
            let is_fedora_rpm = matches!(
                p.source_kind,
                SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
            ) && matches!(
                p.origin.as_str(),
                "fedora" | "updates" | "updates-testing" | "fedora-cisco-openh264"
            );
            let (tier, _) = boreal_core::classify_provenance(&ProvenanceInput {
                source_kind: Some(p.source_kind),
                origin: &p.origin,
                license_spdx: p
                    .license_spdx
                    .as_deref()
                    .or(bundle.app.license_spdx.as_deref()),
                is_gpg_signed: is_fedora_rpm || p.source_kind == SourceKind::Flatpak,
                signed_by_fedora_key: is_fedora_rpm,
                flathub_verified: p.source_kind == SourceKind::Flatpak
                    && p.origin.eq_ignore_ascii_case("flathub")
                    && bundle.app.is_verified,
                has_build_log_url: bundle.app.is_verified,
                has_public_manifest: p.origin.eq_ignore_ascii_case("flathub")
                    || p.origin.eq_ignore_ascii_case("fedora"),
                has_proprietary_tag: !bundle.app.is_foss,
                ..Default::default()
            });
            let (confinement, _) =
                boreal_core::classify_confinement(p.source_kind, &bundle.permissions, &[]);
            SourceRowDto {
                origin: p.origin.clone(),
                source_kind: p.source_kind,
                scope: p.scope,
                pkg_name: p.pkg_name.clone(),
                version,
                trust_tier: tier,
                confinement,
                download_bytes: p.download_bytes,
                install_bytes: p.install_bytes,
                is_installed: p.is_installed,
                has_update: p.has_update,
            }
        })
        .collect()
}

fn format_sources_table(bundle: &ResolvedAppBundle, palette: &Palette) -> String {
    let dtos = build_source_dtos(bundle);
    let headers = [
        "ORIGIN",
        "KIND",
        "VERSION",
        "TRUST TIER",
        "SANDBOX / HOST",
        "DOWNLOAD",
        "INSTALL",
        "STATUS",
    ];
    let rows: Vec<Vec<String>> = dtos
        .iter()
        .map(|s| {
            let status = if s.is_installed && s.has_update {
                palette.bold_yellow("installed (update)")
            } else if s.is_installed {
                palette.bold_green("installed")
            } else {
                palette.dim("available")
            };
            let dl = if s.download_bytes > 0 {
                format_bytes(s.download_bytes as u64)
            } else {
                "-".to_string()
            };
            let inst = if s.install_bytes > 0 {
                format_bytes(s.install_bytes as u64)
            } else {
                "-".to_string()
            };
            vec![
                format!("{} ({})", s.origin, s.scope.as_str()),
                s.source_kind.as_str().to_string(),
                truncate_ellipsis(&s.version, 22),
                trust_tier_badge(s.trust_tier, palette),
                confinement_badge(s.confinement, palette),
                dl,
                inst,
                status,
            ]
        })
        .collect();
    render_table(&headers, &rows, palette)
}

fn cmd_sources(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SourcesArgs,
) -> Result<BorealExitCode> {
    let db = open_catalog_or_hint(paths)?;
    let bundle = resolve_app_bundle(&db, &args.id)?;
    let dtos = build_source_dtos(&bundle);

    if emit_if_structured(&dtos, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{} {}",
        palette.bold_cyan(&bundle.app.display_name),
        palette.dim(&format!(
            "({}) — Source Comparison",
            bundle.app.canonical_id
        ))
    );
    println!();
    print!("{}", format_sources_table(&bundle, palette));

    // Surface migration hint if installed from Fedora OCI and Flathub is also available
    let has_fedora_oci_installed = bundle
        .packages
        .iter()
        .any(|p| p.source_kind == SourceKind::Flatpak && p.origin == "fedora" && p.is_installed);
    let has_flathub = bundle
        .packages
        .iter()
        .any(|p| p.source_kind == SourceKind::Flatpak && p.origin == "flathub");
    if has_fedora_oci_installed && has_flathub {
        println!(
            "\n{} Switch seamlessly with zero data loss: {}",
            palette.bold("Tip:"),
            palette.cyan(&format!(
                "boreal migrate {} --to flathub",
                bundle.app.canonical_id
            ))
        );
    }

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 4. `trust`
// ============================================================================

#[derive(Serialize)]
struct TrustReportOutput<'a> {
    canonical_id: &'a str,
    display_name: &'a str,
    assessment: &'a TrustAssessment,
    portals: Vec<&'a PermissionEntry>,
    static_permissions: Vec<&'a PermissionEntry>,
}

fn cmd_trust(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &TrustArgs,
) -> Result<BorealExitCode> {
    let db = open_catalog_or_hint(paths)?;
    let bundle = resolve_app_bundle(&db, &args.id)?;

    let portals: Vec<&PermissionEntry> = bundle
        .permissions
        .iter()
        .filter(|p| p.source == "portal_runtime" || p.perm_category == "portal")
        .collect();
    let static_perms: Vec<&PermissionEntry> = bundle
        .permissions
        .iter()
        .filter(|p| p.source != "portal_runtime" && p.perm_category != "portal")
        .collect();

    let report = TrustReportOutput {
        canonical_id: &bundle.app.canonical_id,
        display_name: &bundle.app.display_name,
        assessment: &bundle.trust,
        portals: portals.clone(),
        static_permissions: static_perms.clone(),
    };
    if emit_if_structured(&report, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{} {}",
        palette.bold_cyan(&bundle.app.display_name),
        palette.dim(&format!(
            "({}) — 4-Pillar Trust & Fit Report",
            bundle.app.canonical_id
        ))
    );
    println!();

    // Pillar 1: Provenance
    println!(
        "{} {}",
        palette.bold("1. Provenance & Build Integrity:"),
        trust_tier_badge(bundle.trust.provenance, palette)
    );
    println!("   {}", bundle.trust.provenance_reason);
    let license_display = if bundle.trust.is_foss || bundle.app.is_foss {
        palette.green(
            bundle
                .app
                .license_spdx
                .as_deref()
                .unwrap_or("Unknown (FOSS)"),
        )
    } else {
        palette.yellow(
            bundle
                .app
                .license_spdx
                .as_deref()
                .unwrap_or("Proprietary / Unknown"),
        )
    };
    println!("   FOSS License: {license_display}");
    println!();

    // Pillar 2: Capability Nutrition
    println!(
        "{} {}",
        palette.bold("2. Capability Nutrition & Confinement:"),
        confinement_badge(bundle.trust.confinement, palette)
    );
    println!(
        "   Root install scripts: {}",
        if bundle.trust.has_root_install_scripts {
            palette.yellow("Yes (RPM scriptlets run as root during install/upgrade)")
        } else {
            palette.green("None (unprivileged sandboxed deployment)")
        }
    );
    if !portals.is_empty() {
        println!(
            "   {}",
            palette.green("Dynamic XDG Portals (user-prompted):")
        );
        for p in &portals {
            println!("     • {} ({})", p.perm_target, p.access_mode);
        }
    }
    if !bundle.trust.confinement_holes.is_empty() {
        println!(
            "   {}",
            palette.yellow("Static Sandbox Holes / Host Access:")
        );
        for hole in &bundle.trust.confinement_holes {
            println!("     • {hole}");
        }
    } else if bundle.trust.confinement == ConfinementTier::Unknown {
        println!(
            "   {}",
            palette.dim("No permission metadata available; sandbox confinement is unknown.")
        );
    } else {
        println!(
            "   {}",
            palette.green("No static sandbox holes detected (portals-only confinement).")
        );
    }
    println!();

    // Pillar 3: Anti-Features
    println!("{}", palette.bold("3. Anti-Features & Health:"));
    if bundle.trust.anti_features.is_empty() {
        println!("   {}", palette.green("None detected."));
    } else {
        for af in &bundle.trust.anti_features {
            let sev = match af.severity.as_str() {
                "high" => palette.bold_red("[HIGH]"),
                "warn" => palette.bold_yellow("[WARN]"),
                _ => palette.cyan("[INFO]"),
            };
            println!("   {sev} {}: {}", palette.bold(&af.code), af.detail);
            if let Some(url) = &af.evidence_url {
                println!("          Evidence: {}", palette.dim(url));
            }
        }
    }
    println!();

    // Pillar 4: Wayland / Desktop Fit
    println!(
        "{} {}",
        palette.bold("4. Wayland & Display Hardware Fit:"),
        wayland_badge(bundle.trust.wayland_fit, palette)
    );

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 5. `install`
// ============================================================================

#[derive(Serialize)]
struct InstallPreviewOutput {
    target: String,
    backend: String,
    origin: String,
    scope: InstallScope,
    dry_run: bool,
    atomic_guidance: Option<String>,
    rpm_plan: Option<ResolvedPlan>,
    solver_failure: Option<PlanFailure>,
}

/// Detect local package file paths passed to `install` so they are redirected to `sideload`
/// instead of being misclassified as Flatpak IDs by the dot-count heuristic.
pub(crate) fn local_file_install_error(id: &str) -> Option<String> {
    let path = Path::new(id);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let package_ext = matches!(
        ext.as_deref(),
        Some("rpm" | "flatpak" | "flatpakref" | "flatpakrepo" | "appimage")
    );
    let path_like = path.is_absolute()
        || id.contains('/')
        || id.starts_with("./")
        || id.starts_with("../")
        || id.starts_with('~');
    if package_ext || path_like || path.is_file() {
        Some(format!(
            "'{id}' looks like a local file — use `boreal sideload {id}` instead"
        ))
    } else {
        None
    }
}

/// Format the error returned when `--source <X>` matches no package in the resolved bundle.
pub(crate) fn format_missing_source_error(
    id: &str,
    src_req: &str,
    bundle: &ResolvedAppBundle,
) -> String {
    let mut origins = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    for p in &bundle.packages {
        if !p.origin.trim().is_empty() {
            origins.insert(p.origin.clone());
        }
        kinds.insert(p.source_kind.as_str().to_string());
    }
    let origins: Vec<String> = origins.into_iter().collect();
    let kinds: Vec<String> = kinds.into_iter().collect();
    let available = match (origins.is_empty(), kinds.is_empty()) {
        (true, true) => "none".to_string(),
        (false, true) => origins.join(", "),
        (true, false) => kinds.join(", "),
        (false, false) => format!(
            "{} [source kinds: {}]",
            origins.join(", "),
            kinds.join(", ")
        ),
    };
    format!("'{id}' has no '{src_req}' source (available: {available})")
}

async fn cmd_install(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &InstallArgs,
) -> Result<BorealExitCode> {
    if let Some(msg) = local_file_install_error(&args.id) {
        bail!("{msg}");
    }

    let host = HostProbe::detect().await;
    let is_atomic = host.mode.is_atomic();

    // Resolve target against local catalog if synced; otherwise fall back to raw target heuristics
    let mut chosen_kind = if args
        .source
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("flathub") || s.eq_ignore_ascii_case("flatpak"))
    {
        SourceKind::Flatpak
    } else if args
        .source
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("homebrew") || s.eq_ignore_ascii_case("brew"))
    {
        SourceKind::Homebrew
    } else if args.id.split('.').count() >= 3 && args.source.is_none() {
        SourceKind::Flatpak
    } else {
        SourceKind::Rpm
    };
    let mut chosen_origin = args.source.clone().unwrap_or_else(|| match chosen_kind {
        SourceKind::Flatpak => "flathub".to_string(),
        SourceKind::Homebrew => "homebrew".to_string(),
        _ => "fedora".to_string(),
    });
    let mut chosen_pkg = args.id.clone();
    let mut chosen_scope = args.scope.map(Into::into).unwrap_or(InstallScope::System);
    let mut resolved_trust_tier: Option<TrustTier> = None;

    match CatalogDb::open_current(paths) {
        Ok(db) => match resolve_app_bundle(&db, &args.id) {
            Ok(bundle) => {
                resolved_trust_tier = Some(bundle.trust.provenance);
                let picked = if let Some(src_req) = &args.source {
                    match bundle.packages.iter().find(|p| {
                        p.origin.eq_ignore_ascii_case(src_req)
                            || p.source_kind.as_str().eq_ignore_ascii_case(src_req)
                    }) {
                        Some(pkg) => Some(pkg),
                        None => bail!(
                            "{}",
                            format_missing_source_error(&args.id, src_req, &bundle)
                        ),
                    }
                } else if is_atomic {
                    // Prefer Flatpak / Homebrew over host RPM layering on Atomic systems
                    bundle
                        .packages
                        .iter()
                        .find(|p| {
                            matches!(p.source_kind, SourceKind::Flatpak | SourceKind::Homebrew)
                        })
                        .or_else(|| bundle.packages.first())
                } else {
                    bundle.packages.first()
                };

                if let Some(pkg) = picked {
                    chosen_kind = pkg.source_kind;
                    chosen_origin = pkg.origin.clone();
                    chosen_pkg = pkg.pkg_name.clone();
                    if args.scope.is_none() {
                        chosen_scope = pkg.scope;
                    }
                }
            }
            Err(_) if args.source.is_none() => {
                bail!(
                    "no application found matching '{}' (try `boreal search` or pass --source <origin|kind>)",
                    args.id
                );
            }
            Err(_) => {}
        },
        Err(_) if args.source.is_none() => {
            bail!(
                "no application found matching '{}' (no catalog synced; run `boreal sync` first or pass --source <origin|kind>)",
                args.id
            );
        }
        Err(_) => {}
    }

    // Trust policy enforcement (`--min-trust`)
    if let (Some(min_tier), Some(actual)) = (args.min_trust, resolved_trust_tier)
        && actual.as_i64() > i64::from(min_tier)
    {
        let msg = format!(
            "Blocked by trust policy: '{}' has {} (Tier {}), weaker than required --min-trust {}",
            chosen_pkg,
            actual.label(),
            actual.as_i64(),
            min_tier
        );
        if cli.json || cli.yaml {
            emit_if_structured(
                &serde_json::json!({ "blocked": true, "reason": msg }),
                cli.json,
                cli.yaml,
            )?;
        } else {
            eprintln!("{} {msg}", palette.bold_red("POLICY BLOCKED:"));
        }
        return Ok(BorealExitCode::TrustPolicyBlocked);
    }

    // Atomic host guidance when trying to layer an RPM without explicit `--atomic-layer`
    if is_atomic
        && matches!(
            chosen_kind,
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
        )
        && !args.atomic_layer
    {
        let guidance = format!(
            "Detected Fedora Atomic host ({:?}). Layering RPM '{}' directly onto the host image slows OS upgrades.\n\
             Recommended alternatives:\n\
               • Homebrew (CLI tools): brew install {}\n\
               • Distrobox container:  distrobox enter -- sudo dnf5 install {}\n\
               • Flatpak (GUI apps):   boreal install {} --source flathub\n\
             To explicitly layer this RPM onto the Atomic deployment, re-run with `--atomic-layer`.",
            host.mode, chosen_pkg, chosen_pkg, chosen_pkg, args.id
        );
        let preview = InstallPreviewOutput {
            target: chosen_pkg,
            backend: "atomic-guidance".to_string(),
            origin: chosen_origin,
            scope: chosen_scope,
            dry_run: true,
            atomic_guidance: Some(guidance.clone()),
            rpm_plan: None,
            solver_failure: None,
        };
        if emit_if_structured(&preview, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        println!("{} {guidance}", palette.bold_yellow("ATOMIC GUIDANCE:"));
        return Ok(BorealExitCode::Success);
    }

    let preview_only = cli.dry_run || args.diff;

    match chosen_kind {
        SourceKind::Flatpak => {
            let preview = InstallPreviewOutput {
                target: chosen_pkg.clone(),
                backend: "flatpak".to_string(),
                origin: chosen_origin.clone(),
                scope: chosen_scope,
                dry_run: preview_only,
                atomic_guidance: None,
                rpm_plan: None,
                solver_failure: None,
            };
            if preview_only {
                if emit_if_structured(&preview, cli.json, cli.yaml)? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Flatpak install preview: {} from '{}' (scope: {})",
                    palette.bold_cyan("PLAN:"),
                    palette.bold(&chosen_pkg),
                    chosen_origin,
                    chosen_scope.as_str()
                );
                return Ok(BorealExitCode::Success);
            }
            let fp = FlatpakBackend::new();
            let output = fp
                .install(chosen_scope, &chosen_origin, &chosen_pkg)
                .await?;
            if emit_if_structured(
                &serde_json::json!({
                    "installed": chosen_pkg,
                    "backend": "flatpak",
                    "origin": chosen_origin,
                    "scope": chosen_scope.as_str(),
                    "output": output.trim(),
                }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Installed Flatpak {} from '{}'",
                palette.bold_green("OK:"),
                palette.bold(&chosen_pkg),
                chosen_origin
            );
            Ok(BorealExitCode::Success)
        }
        SourceKind::Homebrew => {
            if preview_only {
                let preview = InstallPreviewOutput {
                    target: chosen_pkg.clone(),
                    backend: "homebrew".to_string(),
                    origin: "homebrew".to_string(),
                    scope: InstallScope::User,
                    dry_run: true,
                    atomic_guidance: None,
                    rpm_plan: None,
                    solver_failure: None,
                };
                if emit_if_structured(&preview, cli.json, cli.yaml)? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Homebrew install preview: brew install {}",
                    palette.bold_cyan("PLAN:"),
                    palette.bold(&chosen_pkg)
                );
                return Ok(BorealExitCode::Success);
            }
            let dev = DevToolsBackend::new();
            let out = dev.install_tool("homebrew", &chosen_pkg).await?;
            if emit_if_structured(
                &serde_json::json!({ "installed": chosen_pkg, "backend": "homebrew", "output": out }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Installed Homebrew formula {}",
                palette.bold_green("OK:"),
                palette.bold(&chosen_pkg)
            );
            Ok(BorealExitCode::Success)
        }
        _ => {
            // RPM via Dnf5Backend::plan_goal
            let dnf = Dnf5Backend::new();
            let mut req = TxRequest::install(vec![chosen_pkg.clone()]);
            req.allow_erasing = args.allow_replace;
            if args.no_recommends {
                req.install_weak_deps = Some(false);
            }

            match dnf.plan_goal(&req).await {
                Ok(plan) => {
                    if preview_only {
                        let preview = InstallPreviewOutput {
                            target: chosen_pkg,
                            backend: "dnf5".to_string(),
                            origin: chosen_origin,
                            scope: InstallScope::System,
                            dry_run: true,
                            atomic_guidance: None,
                            rpm_plan: Some(plan.clone()),
                            solver_failure: None,
                        };
                        if emit_if_structured(&preview, cli.json, cli.yaml)? {
                            return Ok(BorealExitCode::Success);
                        }
                        print_resolved_plan(&plan, palette);
                        return Ok(BorealExitCode::Success);
                    }
                    if !cli.quiet {
                        print_resolved_plan(&plan, palette);
                    }
                    execute_dnf5_transaction(&dnf, &req).await?;
                    if emit_if_structured(
                        &serde_json::json!({ "installed": chosen_pkg, "backend": "dnf5", "deltas": plan.deltas.len() }),
                        cli.json,
                        cli.yaml,
                    )? {
                        return Ok(BorealExitCode::Success);
                    }
                    println!(
                        "{} Installed RPM package(s) for {}",
                        palette.bold_green("OK:"),
                        palette.bold(&chosen_pkg)
                    );
                    Ok(BorealExitCode::Success)
                }
                Err(failure) => {
                    let is_policy = matches!(
                        *failure.remediation,
                        SolverRemediation::ProtectedPackageBlocked { .. }
                            | SolverRemediation::SignatureOrKeyRequired { .. }
                    );
                    if emit_if_structured(&failure, cli.json, cli.yaml)? {
                        return Ok(if is_policy {
                            BorealExitCode::TrustPolicyBlocked
                        } else {
                            BorealExitCode::Error
                        });
                    }
                    print_plan_failure(&failure, palette);
                    Ok(if is_policy {
                        BorealExitCode::TrustPolicyBlocked
                    } else {
                        BorealExitCode::Error
                    })
                }
            }
        }
    }
}

/// Run `dnf5 <args...>` as root in CLI mode: directly when UID == 0, or via `sudo` inheriting
/// the user's terminal (`sudo -A` automatically when stdin is not a TTY and `SUDO_ASKPASS` is set).
pub(crate) async fn run_sudo_dnf5_cli(args: &[String]) -> Result<()> {
    if let Err(message) = check_rpm_backend_available(dnf5_cli_available(), host_is_fedora_family())
    {
        return Err(anyhow!(message));
    }

    let is_root = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("Uid:"))
                .and_then(|r| r.split_whitespace().nth(1))
                .and_then(|u| u.parse::<u32>().ok())
        })
        == Some(0);

    let status = if is_root {
        tokio::process::Command::new("dnf5")
            .args(args)
            .status()
            .await
            .context("failed to execute dnf5")?
    } else {
        use std::io::IsTerminal as _;
        let mut cmd = tokio::process::Command::new("sudo");
        if !std::io::stdin().is_terminal() && std::env::var_os("SUDO_ASKPASS").is_some() {
            cmd.arg("-A");
        }
        cmd.arg("--").arg("dnf5").args(args);
        cmd.status().await.context("failed to execute sudo dnf5")?
    };

    if !status.success() {
        bail!("sudo dnf5 exited with status {status}");
    }
    Ok(())
}

/// Build CLI `dnf5` arguments equivalent to a [`TxRequest`] for `sudo` fallback execution.
fn build_dnf5_cli_args_for_req(req: &TxRequest) -> Result<Vec<String>> {
    let mut args = Vec::new();
    match req.operation {
        TxOperation::Install => {
            args.push("install".to_string());
            args.push("-y".to_string());
            if req.allow_erasing {
                args.push("--allowerasing".to_string());
            }
            if let Some(weak) = req.install_weak_deps {
                args.push(format!(
                    "--setopt=install_weak_deps={}",
                    if weak { "True" } else { "False" }
                ));
            }
            args.push("--".to_string());
            args.extend(req.targets.clone());
        }
        TxOperation::Remove => {
            args.push("remove".to_string());
            args.push("-y".to_string());
            args.push("--".to_string());
            args.extend(req.targets.clone());
        }
        TxOperation::Upgrade if !req.offline => {
            args.push("upgrade".to_string());
            args.push("-y".to_string());
            if let Some(weak) = req.install_weak_deps {
                args.push(format!(
                    "--setopt=install_weak_deps={}",
                    if weak { "True" } else { "False" }
                ));
            }
            if !req.targets.is_empty() {
                args.push("--".to_string());
                args.extend(req.targets.clone());
            }
        }
        TxOperation::OfflineUpgrade | TxOperation::Upgrade => {
            args.push("offline-upgrade".to_string());
            args.push("download".to_string());
            args.push("-y".to_string());
            if let Some(weak) = req.install_weak_deps {
                args.push(format!(
                    "--setopt=install_weak_deps={}",
                    if weak { "True" } else { "False" }
                ));
            }
        }
        other => bail!("unsupported dnf5 CLI fallback operation: {other:?}"),
    }
    Ok(args)
}

/// Execute an RPM transaction via `Dnf5Backend::with_session` (`Goal.resolve` + `Goal.do_transaction`),
/// automatically falling back to `sudo dnf5` whenever Polkit requires administrator elevation
/// (e.g. removals, offline upgrades, local RPM sideloads, or desktop sessions without a Polkit agent).
pub(crate) async fn execute_dnf5_transaction(dnf: &Dnf5Backend, req: &TxRequest) -> Result<()> {
    // Removals, offline-upgrades, and local `.rpm` files require `auth_admin_keep` on Fedora 45,
    // which fails over D-Bus without a graphical Polkit agent; invoke `sudo dnf5` directly when
    // running interactively or fall back automatically on any D-Bus authorization error.
    let needs_admin = matches!(
        req.operation,
        TxOperation::Remove | TxOperation::OfflineUpgrade
    ) || req.offline
        || req
            .targets
            .iter()
            .any(|t| t.ends_with(".rpm") || Path::new(t).is_file());
    if needs_admin {
        let cli_args = build_dnf5_cli_args_for_req(req)?;
        return run_sudo_dnf5_cli(&cli_args).await;
    }

    let mut session_opts = OpenSessionOptions::default();
    if let Some(weak) = req.install_weak_deps {
        session_opts.config.insert(
            SafeDnfConfigKey::InstallWeakDeps,
            if weak { "True" } else { "False" }.to_string(),
        );
    }
    let req_clone = req.clone();
    let dbus_res = dnf
        .with_session(session_opts, |session| async move {
            let key_guard = Dnf5Backend::spawn_key_import_handler(
                &session,
                Duration::from_secs(15),
                |_key| async move { Ok(false) },
            )
            .await?;

            let rpm_proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_RPM,
            )
            .await?;
            let goal_proxy = zbus::Proxy::new(
                session.connection(),
                DNF5_BUS_NAME,
                session.path().as_ref(),
                DNF5_IFACE_GOAL,
            )
            .await?;

            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("interactive", Value::from(true));
            match req_clone.operation {
                TxOperation::Install => {
                    rpm_proxy
                        .call::<_, _, ()>("install", &(req_clone.targets.clone(), opts))
                        .await?;
                }
                TxOperation::Remove => {
                    rpm_proxy
                        .call::<_, _, ()>("remove", &(req_clone.targets.clone(), opts))
                        .await?;
                }
                TxOperation::Upgrade | TxOperation::OfflineUpgrade => {
                    rpm_proxy
                        .call::<_, _, ()>("upgrade", &(req_clone.targets.clone(), opts))
                        .await?;
                }
                other => {
                    key_guard.abort();
                    bail!("unsupported direct dnf5 operation: {:?}", other);
                }
            }

            let mut resolve_opts: HashMap<&str, Value<'_>> = HashMap::new();
            resolve_opts.insert("allow_erasing", Value::from(req_clone.allow_erasing));
            resolve_opts.insert("interactive", Value::from(true));
            type GoalItem = (
                String,
                String,
                String,
                HashMap<String, OwnedValue>,
                HashMap<String, OwnedValue>,
            );
            let (_items, code): (Vec<GoalItem>, u32) =
                goal_proxy.call("resolve", &(resolve_opts,)).await?;
            if code == 2 {
                let probs: Vec<String> = goal_proxy
                    .call("get_transaction_problems_string", &())
                    .await
                    .unwrap_or_default();
                key_guard.abort();
                bail!("dnf5 Goal.resolve failed: {}", probs.join("; "));
            }

            let mut tx_opts: HashMap<&str, Value<'_>> = HashMap::new();
            tx_opts.insert("interactive", Value::from(true));
            tx_opts.insert("offline", Value::from(req_clone.offline));
            tx_opts.insert("downloadonly", Value::from(req_clone.download_only));
            tx_opts.insert("comment", Value::from("boreal cli transaction"));
            let res = goal_proxy
                .call::<_, _, ()>("do_transaction", &(tx_opts,))
                .await;
            key_guard.abort();
            res.context("org.rpm.dnf.v0.Goal.do_transaction failed")?;
            Ok(())
        })
        .await;

    match dbus_res {
        Ok(()) => Ok(()),
        Err(err) => {
            let msg = format!("{err:#}").to_ascii_lowercase();
            if msg.contains("not authorized")
                || msg.contains("authorization")
                || msg.contains("policykit")
                || msg.contains("polkit")
                || msg.contains("accessdenied")
                || msg.contains("interactive authentication")
            {
                let cli_args = build_dnf5_cli_args_for_req(req)?;
                run_sudo_dnf5_cli(&cli_args).await
            } else {
                Err(err)
            }
        }
    }
}

fn print_resolved_plan(plan: &ResolvedPlan, palette: &Palette) {
    println!(
        "{} {} transaction ({}, {} item(s)):",
        palette.bold_cyan("RESOLVED PLAN:"),
        plan.operation.as_str(),
        plan.backend_id,
        plan.deltas.len()
    );
    if !plan.deltas.is_empty() {
        let headers = ["ACTION", "PACKAGE", "VERSION", "REPO", "DOWNLOAD", "SIZE"];
        let rows: Vec<Vec<String>> = plan
            .deltas
            .iter()
            .map(|d| {
                vec![
                    d.action.clone(),
                    format!("{}.{}", d.name, d.arch),
                    truncate_ellipsis(&d.evr, 24),
                    d.repo_id.clone(),
                    format_bytes(d.download_bytes),
                    format_bytes(d.install_bytes),
                ]
            })
            .collect();
        print!("{}", render_table(&headers, &rows, palette));
    }
    println!(
        "Download: {}  │  Net Disk Change: {}",
        palette.bold(&format_bytes(plan.total_download_bytes)),
        palette.bold(&format_signed_bytes(plan.net_install_bytes))
    );
    for w in &plan.warnings {
        println!("{} {w}", palette.yellow("Warning:"));
    }
}

fn print_plan_failure(failure: &PlanFailure, palette: &Palette) {
    eprintln!(
        "{} {}",
        palette.bold_red("RESOLUTION FAILED:"),
        failure.summary
    );
    for p in &failure.problems {
        eprintln!("  • {p}");
    }
    match &*failure.remediation {
        SolverRemediation::SafePackageSwap {
            would_remove,
            summary,
            ..
        } => {
            eprintln!("{} {summary}", palette.bold_yellow("Remediation:"));
            eprintln!(
                "  Would replace: {} (re-run with `--allow-replace` to approve)",
                would_remove.join(", ")
            );
        }
        SolverRemediation::ApproveAllowErasing {
            would_remove,
            summary,
        } => {
            eprintln!("{} {summary}", palette.bold_yellow("Remediation:"));
            if !would_remove.is_empty() {
                eprintln!("  Would remove: {}", would_remove.join(", "));
            }
            eprintln!("  Re-run with `--allow-replace` to explicitly approve package removals.");
        }
        SolverRemediation::ProtectedPackageBlocked { packages, summary } => {
            eprintln!("{} {summary}", palette.bold_red("Protected Package Block:"));
            if !packages.is_empty() {
                eprintln!("  Protected: {}", packages.join(", "));
            }
        }
        SolverRemediation::SignatureOrKeyRequired { summary, .. } => {
            eprintln!("{} {summary}", palette.bold_yellow("GPG Verification:"));
        }
        SolverRemediation::SkipBrokenOrDisableRepo {
            failing_repos,
            summary,
        } => {
            eprintln!("{} {summary}", palette.bold_yellow("Repo Failure:"));
            if !failing_repos.is_empty() {
                eprintln!("  Failing repos: {}", failing_repos.join(", "));
            }
        }
        SolverRemediation::FileConflict { paths, summary } => {
            eprintln!("{} {summary}", palette.bold_yellow("File Conflict:"));
            for path in paths {
                eprintln!("  • {path}");
            }
        }
        SolverRemediation::Unclassified { .. } => {}
    }
}

// ============================================================================
// 6. `remove`
// ============================================================================

fn explicit_rpm_source_request(src: &str) -> bool {
    matches!(
        src.trim().to_ascii_lowercase().as_str(),
        "rpm" | "dnf" | "dnf5" | "fedora-rpm"
    )
}

fn is_host_managed_overlay_origin(origin: &str) -> bool {
    origin.eq_ignore_ascii_case("cli-overlay") || origin.eq_ignore_ascii_case("local")
}

fn is_dnf5_managed_installed_rpm(pkg: &PackageRecord) -> bool {
    pkg.is_installed
        && pkg.source_kind == SourceKind::Rpm
        && !is_host_managed_overlay_origin(&pkg.origin)
}

/// Decide how to handle a `remove` target that did not match an installed Flatpak.
/// Returns the dnf5 package name when host RPM removal is appropriate, or a clear error
/// explaining that the target is not installed / is managed by another backend.
pub(crate) fn plan_remove_fallback_target(
    id: &str,
    source_req: Option<&str>,
    bundle_opt: Option<&ResolvedAppBundle>,
) -> Result<String> {
    let Some(bundle) = bundle_opt else {
        if source_req.is_some_and(explicit_rpm_source_request) {
            return Ok(id.to_string());
        }
        bail!(
            "'{id}' is not installed (no catalog entry found; pass `--source rpm` to remove a raw RPM package)"
        );
    };

    let source_matches: Vec<&PackageRecord> = match source_req {
        Some(src) => bundle
            .packages
            .iter()
            .filter(|p| {
                p.origin.eq_ignore_ascii_case(src)
                    || p.source_kind.as_str().eq_ignore_ascii_case(src)
                    || (explicit_rpm_source_request(src) && p.source_kind == SourceKind::Rpm)
            })
            .collect(),
        None => bundle.packages.iter().collect(),
    };
    if let Some(src_req) = source_req
        && source_matches.is_empty()
    {
        bail!("{}", format_missing_source_error(id, src_req, bundle));
    }

    if let Some(pkg) = source_matches
        .iter()
        .copied()
        .find(|p| is_dnf5_managed_installed_rpm(p))
    {
        return Ok(pkg.pkg_name.clone());
    }

    if let Some(pkg) = source_matches
        .iter()
        .copied()
        .find(|p| p.is_installed && is_host_managed_overlay_origin(&p.origin))
    {
        bail!(
            "'{id}' is provided by the host package manager (origin: {}, package: '{}'), not managed by Boreal. \
             Boreal cannot remove host-managed tools or packages; use your host system package manager instead \
             (for example `sudo pacman -R {}` on Arch-based systems, or the equivalent remove command for your distro).",
            pkg.origin,
            pkg.pkg_name,
            pkg.pkg_name
        );
    }

    if let Some(pkg) = source_matches.iter().copied().find(|p| {
        p.is_installed
            && (p.source_kind == SourceKind::Homebrew
                || p.origin.eq_ignore_ascii_case("homebrew")
                || p.origin.eq_ignore_ascii_case("homebrew-core"))
    }) {
        bail!(
            "'{id}' is installed via Homebrew ('{}'); Boreal remove does not manage Homebrew packages — run `brew uninstall {}`",
            pkg.pkg_name,
            pkg.pkg_name
        );
    }

    if let Some(pkg) = source_matches.iter().copied().find(|p| p.is_installed) {
        match pkg.source_kind {
            SourceKind::Flatpak => {
                bail!(
                    "'{id}' is not installed as a Flatpak on this host (catalog lists '{}' from '{}')",
                    pkg.pkg_name,
                    pkg.origin
                );
            }
            SourceKind::AppImage => {
                bail!(
                    "'{id}' is a locally managed AppImage ('{}'); remove it via its AppImage management entry instead of `boreal remove`",
                    pkg.pkg_name
                );
            }
            _ => {
                bail!(
                    "'{id}' is installed via {} (origin: '{}'), which `boreal remove` does not manage",
                    pkg.source_kind.as_str(),
                    pkg.origin
                );
            }
        }
    }

    // No package is recorded as installed. A CLI-overlay package means the tool is (or may
    // be) provided by the host package manager; explain that instead of invoking dnf5.
    if let Some(pkg) = source_matches
        .iter()
        .copied()
        .find(|p| is_host_managed_overlay_origin(&p.origin))
    {
        bail!(
            "'{id}' is provided by the host package manager (origin: {}, package: '{}'), not managed by Boreal. \
             Boreal cannot remove host-managed tools or packages; use your host system package manager instead \
             (for example `sudo pacman -R {}` on Arch-based systems, or the equivalent remove command for your distro).",
            pkg.origin,
            pkg.pkg_name,
            pkg.pkg_name
        );
    }

    // Explicit `--source rpm` (or an explicit origin/source-kind naming an RPM) may remove a
    // non-installed package name via dnf5 (dnf5 will report if it isn't installed).
    if source_req.is_some()
        && let Some(pkg) = source_matches
            .iter()
            .copied()
            .find(|p| p.source_kind == SourceKind::Rpm)
    {
        return Ok(pkg.pkg_name.clone());
    }

    bail!("'{id}' is not installed")
}

async fn cmd_remove(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &RemoveArgs,
) -> Result<BorealExitCode> {
    let fp = FlatpakBackend::new();
    let installed_fps = fp.list_installed_refs(false).unwrap_or_default();

    // Check if target matches an installed Flatpak
    let matched_fp = installed_fps.iter().find(|r| {
        (r.app_id.eq_ignore_ascii_case(&args.id)
            || r.app_id
                .rsplit('.')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(&args.id)))
            && args
                .scope
                .map(InstallScope::from)
                .is_none_or(|sc| r.scope == sc)
            && args
                .source
                .as_deref()
                .is_none_or(|orig| r.origin.eq_ignore_ascii_case(orig))
    });

    if let Some(fp_ref) = matched_fp {
        let data_dir = fp.paths().var_app_dir.join(&fp_ref.app_id);
        let data_bytes = dir_bytes(&data_dir);

        if cli.dry_run {
            let preview = serde_json::json!({
                "action": "remove",
                "backend": "flatpak",
                "app_id": fp_ref.app_id,
                "scope": fp_ref.scope.as_str(),
                "origin": fp_ref.origin,
                "snapshot_first": args.snapshot_first,
                "zap_data": args.zap,
                "var_app_bytes": data_bytes,
                "dry_run": true,
            });
            if emit_if_structured(&preview, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Would remove Flatpak {} ({}, origin: {})",
                palette.bold_cyan("DRY-RUN:"),
                palette.bold(&fp_ref.app_id),
                fp_ref.scope.as_str(),
                fp_ref.origin
            );
            if args.snapshot_first {
                println!("  • Would snapshot ~/.var/app/{} first", fp_ref.app_id);
            }
            if args.zap {
                println!(
                    "  • Would ZAP user data at {} ({})",
                    data_dir.display(),
                    format_bytes(data_bytes)
                );
            }
            return Ok(BorealExitCode::Success);
        }

        let mut snap_id = None;
        if args.snapshot_first && data_dir.is_dir() {
            let snap = fp.snapshot_app_data(&fp_ref.app_id, Some("pre-remove snapshot"))?;
            snap_id = Some(snap.snapshot_id.clone());
            if !cli.quiet && !cli.json && !cli.yaml {
                println!(
                    "{} Created pre-remove snapshot {} ({:?})",
                    palette.green("SNAPSHOT:"),
                    snap.snapshot_id,
                    snap.storage_mode
                );
            }
        }

        fp.uninstall(fp_ref.scope, &fp_ref.app_id, args.zap).await?;
        if emit_if_structured(
            &serde_json::json!({
                "removed": fp_ref.app_id,
                "backend": "flatpak",
                "zapped": args.zap,
                "snapshot_id": snap_id,
            }),
            cli.json,
            cli.yaml,
        )? {
            return Ok(BorealExitCode::Success);
        }
        println!(
            "{} Removed Flatpak {}{}",
            palette.bold_green("OK:"),
            palette.bold(&fp_ref.app_id),
            if args.zap { " (user data zapped)" } else { "" }
        );
        return Ok(BorealExitCode::Success);
    }

    // Fall back to RPM removal via Dnf5Backend only when the target is genuinely
    // dnf5-managed (or the caller explicitly asked for `--source rpm`).
    let catalog_bundle = CatalogDb::open_current(paths)
        .ok()
        .and_then(|db| resolve_app_bundle(&db, &args.id).ok());
    let target_pkg =
        plan_remove_fallback_target(&args.id, args.source.as_deref(), catalog_bundle.as_ref())?;

    let dnf = Dnf5Backend::new();
    let req = TxRequest::remove(vec![target_pkg.clone()]);
    match dnf.plan_goal(&req).await {
        Ok(plan) => {
            if cli.dry_run {
                if emit_if_structured(&plan, cli.json, cli.yaml)? {
                    return Ok(BorealExitCode::Success);
                }
                print_resolved_plan(&plan, palette);
                return Ok(BorealExitCode::Success);
            }
            if !cli.quiet {
                print_resolved_plan(&plan, palette);
            }
            execute_dnf5_transaction(&dnf, &req).await?;
            if emit_if_structured(
                &serde_json::json!({ "removed": target_pkg, "backend": "dnf5" }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Removed RPM package {}",
                palette.bold_green("OK:"),
                palette.bold(&target_pkg)
            );
            Ok(BorealExitCode::Success)
        }
        Err(failure) => {
            let is_policy = matches!(
                *failure.remediation,
                SolverRemediation::ProtectedPackageBlocked { .. }
            );
            if emit_if_structured(&failure, cli.json, cli.yaml)? {
                return Ok(if is_policy {
                    BorealExitCode::TrustPolicyBlocked
                } else {
                    BorealExitCode::Error
                });
            }
            print_plan_failure(&failure, palette);
            Ok(if is_policy {
                BorealExitCode::TrustPolicyBlocked
            } else {
                BorealExitCode::Error
            })
        }
    }
}

// ============================================================================
// 7. `migrate`
// ============================================================================

/// Resolve and validate the installed app, source remote, and target remote for `migrate`.
/// Never fabricates a source remote when the app is not installed.
pub(crate) fn resolve_migration_endpoints(
    id: &str,
    from: Option<&str>,
    to: &str,
    installed_refs: &[InstalledFlatpakRef],
    remotes: &[RepoDescriptor],
) -> Result<(String, String, InstallScope)> {
    let Some(installed) = installed_refs
        .iter()
        .find(|r| r.app_id.eq_ignore_ascii_case(id))
    else {
        bail!("Flatpak app '{id}' is not installed (use `boreal search` to find installed apps)");
    };
    if let Some(requested_from) = from
        && !installed.origin.eq_ignore_ascii_case(requested_from)
    {
        bail!(
            "Flatpak app '{id}' is installed from '{}', not '{requested_from}'",
            installed.origin
        );
    }
    let mut available: Vec<String> = remotes.iter().map(|r| r.id.clone()).collect();
    available.sort();
    available.dedup();
    if !remotes.iter().any(|r| r.id.eq_ignore_ascii_case(to)) {
        let list = if available.is_empty() {
            "none".to_string()
        } else {
            available.join(", ")
        };
        bail!("'{to}' is not a configured Flatpak remote (available: {list})");
    }
    if installed.origin.eq_ignore_ascii_case(to) {
        bail!(
            "Flatpak app '{id}' is already installed from '{}'; nothing to migrate",
            installed.origin
        );
    }
    Ok((
        installed.app_id.clone(),
        installed.origin.clone(),
        installed.scope,
    ))
}

async fn cmd_migrate(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &MigrateArgs,
) -> Result<BorealExitCode> {
    let fp = FlatpakBackend::new();
    cmd_migrate_with_backend(cli, paths, palette, args, &fp).await
}

pub(crate) async fn cmd_migrate_with_backend(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &MigrateArgs,
    fp: &FlatpakBackend,
) -> Result<BorealExitCode> {
    let installed_refs = fp.list_installed_refs(false).unwrap_or_default();
    let remotes = fp.list_remotes_sync().unwrap_or_default();
    let (from_app_id, from_remote, installed_scope) = resolve_migration_endpoints(
        &args.id,
        args.from.as_deref(),
        &args.to,
        &installed_refs,
        &remotes,
    )?;
    let scope = args
        .scope
        .map(InstallScope::from)
        .unwrap_or(installed_scope);

    let merger = IdentityMerger::new(SourcePolicyProfile::FedoraBalanced);
    let to_app_id = args.to_id.clone().unwrap_or_else(|| {
        if args.to.eq_ignore_ascii_case("flathub") {
            merger.canonicalize_id(&from_app_id)
        } else {
            from_app_id.clone()
        }
    });

    // Try to gather installed & target versions from catalog for downgrade risk detection
    let mut installed_ver: Option<String> = None;
    let mut target_ver: Option<String> = None;
    if let Ok(db) = CatalogDb::open_current(paths)
        && let Ok(bundle) = resolve_app_bundle(&db, &from_app_id)
    {
        installed_ver = bundle
            .packages
            .iter()
            .find(|p| {
                p.source_kind == SourceKind::Flatpak && p.origin.eq_ignore_ascii_case(&from_remote)
            })
            .and_then(|p| p.installed_evr.clone().or_else(|| p.available_evr.clone()));
        target_ver = bundle
            .packages
            .iter()
            .find(|p| {
                p.source_kind == SourceKind::Flatpak && p.origin.eq_ignore_ascii_case(&args.to)
            })
            .and_then(|p| p.available_evr.clone());
    }

    let plan = fp.plan_migration(
        &from_app_id,
        &from_remote,
        &to_app_id,
        &args.to,
        installed_ver.as_deref(),
        target_ver.as_deref(),
        scope,
    )?;

    if cli.dry_run {
        if emit_if_structured(&plan, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        print_migration_plan(&plan, palette);
        println!(
            "\n{}",
            palette.dim("Dry-run complete. Re-run without --dry-run to execute migration.")
        );
        return Ok(BorealExitCode::Success);
    }

    if !cli.quiet && !cli.json && !cli.yaml {
        print_migration_plan(&plan, palette);
    }

    let outcome = fp
        .execute_migration(
            &plan,
            &MigrationExecOptions {
                acknowledge_downgrade_risk: args.ack_downgrade || cli.yes,
                allow_while_running: args.allow_running,
                dry_run: false,
            },
        )
        .await?;

    if emit_if_structured(&outcome, cli.json, cli.yaml)? {
        return Ok(if outcome.succeeded {
            BorealExitCode::Success
        } else {
            BorealExitCode::Error
        });
    }

    if outcome.succeeded {
        println!(
            "\n{} {}",
            palette.bold_green("MIGRATION COMPLETE:"),
            outcome.summary
        );
        println!(
            "  7-day revert snapshot: {} (until {})",
            outcome.snapshot_dir.display(),
            format_timestamp(outcome.revert_retain_until)
        );
        Ok(BorealExitCode::Success)
    } else {
        eprintln!(
            "\n{} {}",
            palette.bold_red("MIGRATION FAILED:"),
            outcome.summary
        );
        Ok(BorealExitCode::Error)
    }
}

fn print_migration_plan(plan: &boreal_backends::MigrationPlan, palette: &Palette) {
    println!(
        "{} {} ({}) → {} ({}) [scope: {}]",
        palette.bold_cyan("6-PHASE ZERO-DATA-LOSS MIGRATION PLAN:"),
        palette.bold(&plan.from_app_id),
        plan.from_remote,
        palette.bold(&plan.to_app_id),
        plan.to_remote,
        plan.scope.as_str()
    );
    if plan.id_mismatch {
        println!(
            "  {} ID mismatch handled cleanly ({})",
            palette.yellow("Note:"),
            if plan.case_only_mismatch {
                "case-only Fedora OCI ↔ Flathub mismatch"
            } else {
                "distinct reverse-DNS IDs"
            }
        );
    }
    if plan.app_is_running {
        println!(
            "  {} Application appears to be running; close it before cutover.",
            palette.bold_yellow("Warning:")
        );
    }
    if let Some(risk) = &plan.downgrade_risk {
        println!(
            "  {} {}",
            palette.bold_yellow("Downgrade Risk:"),
            risk.warning
        );
    }
    println!(
        "  User data: {}  │  Required free: {}  │  Available: {} ({})",
        format_bytes(plan.source_data_bytes),
        format_bytes(plan.required_free_bytes),
        format_bytes(plan.available_free_bytes),
        if plan.has_sufficient_space {
            palette.green("OK")
        } else {
            palette.bold_red("INSUFFICIENT")
        }
    );
    if !plan.stripped_override_keys.is_empty() {
        println!(
            "  Sanitized Fedora runtime override keys: {}",
            plan.stripped_override_keys.join(", ")
        );
    }
    if !plan.rewritten_override_refs.is_empty() {
        println!(
            "  Rewritten override ID refs: {}",
            plan.rewritten_override_refs.join(", ")
        );
    }
    println!();
    for (idx, step) in plan.steps.iter().enumerate() {
        println!("  Phase {}: {}", idx + 1, step.description);
    }
}

// ============================================================================
// 8. `sideload`
// ============================================================================

#[derive(Serialize)]
struct SideloadInspection {
    file: String,
    kind: String,
    file_size: u64,
    sha256: String,
    sha256_verified: Option<bool>,
    trust_tier: TrustTier,
    details: BTreeMap<String, String>,
    warnings: Vec<String>,
}

/// Inspect an RPM file with the external `rpm` binary, recording metadata in `details` and
/// any failures / skipped checks as explicit warnings (never silently returning empty details).
pub(crate) async fn inspect_rpm_file(
    path: &Path,
    rpm_bin: &Path,
    details: &mut BTreeMap<String, String>,
    warnings: &mut Vec<String>,
) {
    match tokio::process::Command::new(rpm_bin)
        .args([
            "-qp",
            "--qf",
            "%{NAME}\n%{EVR}\n%{ARCH}\n%{LICENSE}\n%{SUMMARY}\n%{SIGPGP:pgpsig}",
            "--",
        ])
        .arg(path)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_string)
                .collect();
            if let Some(v) = lines.first() {
                details.insert("name".into(), v.clone());
            }
            if let Some(v) = lines.get(1) {
                details.insert("evr".into(), v.clone());
            }
            if let Some(v) = lines.get(2) {
                details.insert("arch".into(), v.clone());
            }
            if let Some(v) = lines.get(3) {
                details.insert("license".into(), v.clone());
            }
            if let Some(v) = lines.get(4) {
                details.insert("summary".into(), v.clone());
            }
            if let Some(sig) = lines.get(5) {
                details.insert("signature".into(), sig.clone());
                if sig.contains("(none)") || sig.trim().is_empty() {
                    warnings.push("RPM package is unsigned (Tier 5 local sideload).".into());
                }
            }
        }
        Ok(out) => {
            warnings.push(format!(
                "rpm failed to inspect '{}' ({}) — RPM metadata, signature and scriptlet checks skipped",
                path.display(),
                out.status
            ));
            return;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            warnings.push(
                "rpm binary not found — RPM metadata, signature and scriptlet checks skipped"
                    .to_string(),
            );
            return;
        }
        Err(err) => {
            warnings.push(format!(
                "failed to run rpm ({err}) — RPM metadata, signature and scriptlet checks skipped"
            ));
            return;
        }
    }

    match tokio::process::Command::new(rpm_bin)
        .args(["-qp", "--scripts", "--"])
        .arg(path)
        .output()
        .await
    {
        Ok(sc) if sc.status.success() => {
            if !String::from_utf8_lossy(&sc.stdout).trim().is_empty() {
                details.insert("root_scripts".into(), "present".into());
                warnings
                    .push("RPM contains install/uninstall scriptlets that execute as root.".into());
            }
        }
        Ok(sc) => {
            warnings.push(format!(
                "rpm scriptlet inspection failed ({}) — RPM root scriptlet checks skipped",
                sc.status
            ));
        }
        Err(err) => {
            warnings.push(format!(
                "failed to run rpm for scriptlet inspection ({err}) — RPM root scriptlet checks skipped"
            ));
        }
    }
}

async fn cmd_sideload(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SideloadArgs,
) -> Result<BorealExitCode> {
    let path = &args.file;
    if !path.is_file() {
        bail!("file not found: {}", path.display());
    }

    let meta = std::fs::metadata(path)?;
    let file_size = meta.len();
    let mut magic = [0u8; 8];
    {
        let mut f = std::fs::File::open(path)?;
        let _ = f.read(&mut magic)?;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_rpm = ext == "rpm" || magic[0..4] == [0xED, 0xAB, 0xEE, 0xDB];
    let is_flatpak = matches!(ext.as_str(), "flatpak" | "flatpakref" | "flatpakrepo");
    let is_appimage = ext == "appimage" || &magic[0..4] == b"\x7fELF";

    if is_rpm && args.integrate {
        bail!(
            "--integrate is not supported for RPM packages: '{}' is a local RPM. Install it with your distribution package manager (on Fedora: `sudo dnf5 install {}`; elsewhere use your distro's package manager), or run `boreal sideload` without --integrate to inspect it.",
            path.display(),
            path.display()
        );
    }

    if is_appimage && !is_rpm && !is_flatpak {
        let backend = LocalAppImageBackend::with_dirs(
            paths.appimages_dir(),
            paths.data_dir.join("applications"),
        );
        let info = backend.inspect_file(path).await?;
        let sha_match = args
            .sha256
            .as_deref()
            .map(|exp| info.sha256_hex.eq_ignore_ascii_case(exp.trim()));
        if sha_match == Some(false) {
            let msg = format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                path.display(),
                args.sha256.as_deref().unwrap_or(""),
                info.sha256_hex
            );
            if cli.json || cli.yaml {
                emit_if_structured(
                    &serde_json::json!({ "blocked": true, "error": msg, "info": info }),
                    cli.json,
                    cli.yaml,
                )?;
            } else {
                eprintln!("{} {msg}", palette.bold_red("SHA-256 MISMATCH:"));
            }
            return Ok(BorealExitCode::TrustPolicyBlocked);
        }

        if args.integrate && !cli.dry_run {
            let managed = backend
                .integrate(
                    path,
                    &AppImageIntegrateOptions {
                        display_name: None,
                        force_extract: args.force_extract,
                        expected_sha256: args.sha256.clone(),
                        desktop_exec_args: Vec::new(),
                    },
                )
                .await?;
            if emit_if_structured(&managed, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Integrated AppImage '{}' -> {}",
                palette.bold_green("OK:"),
                managed.name,
                managed.binary_path.display()
            );
            println!("  Desktop entry: {}", managed.desktop_file_path.display());
            println!("  SHA-256:       {}", managed.sha256_hex);
            return Ok(BorealExitCode::Success);
        }

        if emit_if_structured(&info, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        println!(
            "{} {} ({})",
            palette.bold_cyan("APPIMAGE INSPECTION:"),
            path.display(),
            format_bytes(info.file_size)
        );
        println!(
            "  Format:      ELF{}-bit · AppImage Type {} · Payload: {:?}",
            info.elf_bits, info.appimage_type, info.payload_kind
        );
        println!("  Offset:      {} bytes", info.payload_offset);
        println!("  SHA-256:     {}", info.sha256_hex);
        println!(
            "  FUSE Ready:  libfuse2={}  libfuse3={}  fusermount={}  fusermount3={}",
            yes_no(info.fuse_support.has_fuse2, palette),
            yes_no(info.fuse_support.has_fuse3, palette),
            yes_no(info.fuse_support.has_fusermount, palette),
            yes_no(info.fuse_support.has_fusermount3, palette),
        );
        println!(
            "  Extraction:  {}",
            if info.requires_extraction {
                palette.yellow(&format!(
                    "Required (~{} unpacked disk estimate)",
                    format_bytes(info.estimated_unpacked_bytes)
                ))
            } else {
                palette.green("Direct FUSE mount supported")
            }
        );
        println!(
            "  Trust Tier:  {}",
            trust_tier_badge(TrustTier::Tier5UnverifiedLocal, palette)
        );
        return Ok(BorealExitCode::Success);
    }

    let sha256 = compute_file_sha256(path)?;
    let sha_match = args
        .sha256
        .as_deref()
        .map(|exp| sha256.eq_ignore_ascii_case(exp.trim()));
    if sha_match == Some(false) {
        if cli.json || cli.yaml {
            emit_if_structured(
                &serde_json::json!({ "blocked": true, "sha256": sha256, "expected": args.sha256 }),
                cli.json,
                cli.yaml,
            )?;
        } else {
            eprintln!(
                "{} SHA-256 mismatch: expected {}, got {}",
                palette.bold_red("SHA-256 MISMATCH:"),
                args.sha256.as_deref().unwrap_or(""),
                sha256
            );
        }
        return Ok(BorealExitCode::TrustPolicyBlocked);
    }

    let mut details = BTreeMap::new();
    let mut warnings = Vec::new();
    let kind = if is_rpm {
        inspect_rpm_file(path, Path::new("rpm"), &mut details, &mut warnings).await;
        "rpm".to_string()
    } else if is_flatpak {
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=')
                    && matches!(
                        k.trim(),
                        "Name" | "Title" | "Url" | "RuntimeRepo" | "Branch" | "SuggestRemoteName"
                    )
                {
                    details.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
        ext
    } else {
        warnings.push("Unrecognized package magic bytes.".into());
        "unknown".to_string()
    };

    let inspection = SideloadInspection {
        file: path.display().to_string(),
        kind: kind.clone(),
        file_size,
        sha256: sha256.clone(),
        sha256_verified: sha_match,
        trust_tier: TrustTier::Tier5UnverifiedLocal,
        details: details.clone(),
        warnings: warnings.clone(),
    };

    if emit_if_structured(&inspection, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{} {} ({}, {})",
        palette.bold_cyan("SIDELOAD INSPECTION:"),
        path.display(),
        kind.to_uppercase(),
        format_bytes(file_size)
    );
    println!("  SHA-256:     {sha256}");
    println!(
        "  Trust Tier:  {}",
        trust_tier_badge(TrustTier::Tier5UnverifiedLocal, palette)
    );
    for (k, v) in &details {
        println!("  {:<12} {v}", format!("{k}:"));
    }
    for w in &warnings {
        println!("  {} {w}", palette.bold_yellow("Warning:"));
    }

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 9. `update`
// ============================================================================

#[derive(Serialize)]
struct UpdateReportOutput {
    plan: TwoLanePlan,
    lane_filter: String,
    cve_only: bool,
    reboot_required: bool,
    total_matching: usize,
}

async fn gather_two_lane_updates(cve_only: bool) -> (TwoLanePlan, bool) {
    let dnf = Dnf5Backend::new();
    let fp = FlatpakBackend::new();
    let fw = FwupdBackend::new();

    let mut items: Vec<UpdateItem> = Vec::new();

    // Flatpak updates
    if let Ok(mut fp_updates) = fp.list_updates().await {
        items.append(&mut fp_updates);
    }

    // DNF5 RPM updates + available security advisories
    let staged_offline = dnf
        .offline_status()
        .await
        .map(|s| s.pending)
        .unwrap_or(false);
    let mut sec_pkg_advisories: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(advisories) = dnf.list_advisories_filtered("available").await {
        for adv in advisories {
            let is_sec =
                adv.advisory_type.eq_ignore_ascii_case("security") || !adv.cve_ids.is_empty();
            if is_sec {
                for pkg in adv.packages {
                    sec_pkg_advisories
                        .entry(pkg.pkg_name.to_ascii_lowercase())
                        .or_default()
                        .push(adv.advisory_id.clone());
                }
            }
        }
    }
    if let Ok(mut rpm_updates) = dnf.list_upgrades().await {
        for u in &mut rpm_updates {
            if let Some(advs) = sec_pkg_advisories.get(&u.pkg_name.to_ascii_lowercase()) {
                u.is_security = true;
                u.advisory_ids = advs.clone();
            }
        }
        items.append(&mut rpm_updates);
    }

    // Hardware firmware updates via fwupd
    let fw_updates = fw.list_updates().await.unwrap_or_default();
    let tpm2_luks = fw
        .battery_gate()
        .await
        .map(|g| g.tpm2_luks_detected)
        .unwrap_or(false);

    let classifier = TwoLaneClassifier::new();
    let mut plan =
        classifier.classify_with_firmware(&items, &fw_updates, staged_offline, tpm2_luks);

    if cve_only {
        plan.lane1_live
            .retain(|u| u.is_security || !u.advisory_ids.is_empty());
        plan.lane2_offline_reboot
            .retain(|u| u.is_security || !u.advisory_ids.is_empty());
    }

    let needs_reboot = staged_offline
        || dnf
            .needs_restarting()
            .await
            .map(|nr| nr.reboot_required)
            .unwrap_or(false);

    (plan, needs_reboot)
}

async fn cmd_update(
    cli: &Cli,
    _paths: &BorealPaths,
    palette: &Palette,
    args: &UpdateArgs,
) -> Result<BorealExitCode> {
    let (mut plan, needs_reboot) = gather_two_lane_updates(args.cve_only).await;

    // Filter lanes by `--lane`
    let lane_label = match args.lane {
        UpdateLaneArg::Instant => {
            plan.lane2_offline_reboot.clear();
            "instant"
        }
        UpdateLaneArg::System => {
            plan.lane1_live.clear();
            "system"
        }
        UpdateLaneArg::All => "all",
    };

    let total_matching = plan.lane1_live.len() + plan.lane2_offline_reboot.len();
    let report = UpdateReportOutput {
        plan: plan.clone(),
        lane_filter: lane_label.to_string(),
        cve_only: args.cve_only,
        reboot_required: needs_reboot,
        total_matching,
    };

    if args.check || args.diff || cli.dry_run {
        if emit_if_structured(&report, cli.json, cli.yaml)? {
            return Ok(update_check_exit_code(
                args.check,
                total_matching,
                needs_reboot,
            ));
        }

        print_two_lane_plan(&plan, needs_reboot, palette);

        // If `--diff` and RPM updates exist, also resolve full DNF5 Goal diff
        let has_rpms = plan
            .lane1_live
            .iter()
            .chain(plan.lane2_offline_reboot.iter())
            .any(|u| u.source_kind == SourceKind::Rpm);
        if args.diff && has_rpms {
            let dnf = Dnf5Backend::new();
            let offline = plan.rpm_lane == Some(UpdateLane::Lane2OfflineReboot);
            if let Ok(resolved) = dnf.plan_goal(&TxRequest::upgrade_all(offline)).await {
                println!();
                print_resolved_plan(&resolved, palette);
            }
        }

        return Ok(update_check_exit_code(
            args.check,
            total_matching,
            needs_reboot,
        ));
    }

    // Live apply
    if total_matching == 0 {
        if emit_if_structured(&report, cli.json, cli.yaml)? {
            return Ok(if needs_reboot {
                BorealExitCode::RebootRequired
            } else {
                BorealExitCode::Success
            });
        }
        println!("{}", palette.bold_green("Everything is up to date."));
        return Ok(if needs_reboot {
            BorealExitCode::RebootRequired
        } else {
            BorealExitCode::Success
        });
    }

    let mut staged_reboot_now = needs_reboot;

    // Lane 1: Live Flatpaks (and clean whole-batch live RPMs when eligible)
    if !plan.lane1_live.is_empty() {
        let has_sys_fp = plan
            .lane1_live
            .iter()
            .any(|u| u.source_kind == SourceKind::Flatpak && u.scope == InstallScope::System);
        let has_usr_fp = plan
            .lane1_live
            .iter()
            .any(|u| u.source_kind == SourceKind::Flatpak && u.scope == InstallScope::User);
        let fp = FlatpakBackend::new();
        if has_sys_fp {
            fp.update(InstallScope::System, None).await?;
        }
        if has_usr_fp {
            fp.update(InstallScope::User, None).await?;
        }
        if plan.rpm_lane == Some(UpdateLane::Lane1Live)
            && plan
                .lane1_live
                .iter()
                .any(|u| u.source_kind == SourceKind::Rpm)
        {
            let dnf = Dnf5Backend::new();
            execute_dnf5_transaction(&dnf, &TxRequest::upgrade_all(false)).await?;
        }
    }

    // Lane 2: Stage offline RPM upgrade atomically (`offline = true`)
    if !plan.lane2_offline_reboot.is_empty()
        && plan
            .lane2_offline_reboot
            .iter()
            .any(|u| u.source_kind == SourceKind::Rpm)
    {
        let dnf = Dnf5Backend::new();
        execute_dnf5_transaction(&dnf, &TxRequest::upgrade_all(true)).await?;
        staged_reboot_now = true;
    }

    if emit_if_structured(
        &serde_json::json!({
            "applied_lane1": plan.lane1_live.len(),
            "staged_lane2": plan.lane2_offline_reboot.len(),
            "reboot_required": staged_reboot_now,
        }),
        cli.json,
        cli.yaml,
    )? {
        return Ok(if staged_reboot_now {
            BorealExitCode::RebootRequired
        } else {
            BorealExitCode::Success
        });
    }

    println!(
        "{} Processed {} live update(s) and {} offline/system update(s).",
        palette.bold_green("UPDATE COMPLETE:"),
        plan.lane1_live.len(),
        plan.lane2_offline_reboot.len()
    );
    if staged_reboot_now {
        println!(
            "{} A reboot is required to complete staged system/driver updates.",
            palette.bold_yellow("REBOOT REQUIRED:")
        );
        Ok(BorealExitCode::RebootRequired)
    } else {
        Ok(BorealExitCode::Success)
    }
}

/// Pure scriptable exit code helper for `boreal update --check`.
pub fn update_check_exit_code(
    check_flag: bool,
    matching_updates: usize,
    needs_reboot: bool,
) -> BorealExitCode {
    if check_flag {
        if matching_updates > 0 {
            BorealExitCode::UpdatesAvailable
        } else if needs_reboot {
            BorealExitCode::RebootRequired
        } else {
            BorealExitCode::Success
        }
    } else {
        BorealExitCode::Success
    }
}

fn print_two_lane_plan(plan: &TwoLanePlan, needs_reboot: bool, palette: &Palette) {
    println!(
        "{}  ({} live, {} system/reboot)",
        palette.bold_cyan("TWO-LANE UPDATE PLAN"),
        plan.lane1_live.len(),
        plan.lane2_offline_reboot.len()
    );

    if let Some(warn_msg) = &plan.invalidation_warning {
        println!("{} {warn_msg}", palette.bold_yellow("OFFLINE GUARD:"));
    }
    if plan.tpm2_luks_advisory {
        println!(
            "{} UEFI firmware capsule updates may alter TPM2 PCRs — have your LUKS recovery key ready.",
            palette.bold_yellow("TPM2/LUKS ADVISORY:")
        );
    }
    if needs_reboot {
        println!(
            "{} System currently requires a restart for previously applied/staged updates.",
            palette.yellow("REBOOT NOTICE:")
        );
    }

    if !plan.lane1_live.is_empty() {
        println!(
            "\n{}",
            palette.bold_green("Lane 1 · Ready Now (Zero Reboot):")
        );
        let headers = ["PACKAGE", "SOURCE", "VERSION", "SECURITY", "SIZE"];
        let rows: Vec<Vec<String>> = plan
            .lane1_live
            .iter()
            .map(|u| {
                vec![
                    u.pkg_name.clone(),
                    format!("{}:{}", u.source_kind.as_str(), u.origin),
                    truncate_ellipsis(&u.available_evr, 24),
                    if u.is_security {
                        palette.bold_red("SECURITY")
                    } else {
                        palette.dim("-")
                    },
                    if u.download_bytes > 0 {
                        format_bytes(u.download_bytes)
                    } else {
                        "-".into()
                    },
                ]
            })
            .collect();
        print!("{}", render_table(&headers, &rows, palette));
    }

    if !plan.lane2_offline_reboot.is_empty() {
        println!(
            "\n{}",
            palette.bold_yellow("Lane 2 · System, Drivers & Firmware (Next Restart):")
        );
        for reason in &plan.rpm_reboot_reasons {
            println!("  {} {reason}", palette.dim("•"));
        }
        let headers = ["PACKAGE", "SOURCE", "VERSION", "SECURITY", "SIZE"];
        let rows: Vec<Vec<String>> = plan
            .lane2_offline_reboot
            .iter()
            .map(|u| {
                vec![
                    u.pkg_name.clone(),
                    format!("{}:{}", u.source_kind.as_str(), u.origin),
                    truncate_ellipsis(&u.available_evr, 24),
                    if u.is_security {
                        palette.bold_red("SECURITY")
                    } else {
                        palette.dim("-")
                    },
                    if u.download_bytes > 0 {
                        format_bytes(u.download_bytes)
                    } else {
                        "-".into()
                    },
                ]
            })
            .collect();
        print!("{}", render_table(&headers, &rows, palette));
    }

    if plan.lane1_live.is_empty() && plan.lane2_offline_reboot.is_empty() {
        println!("{}", palette.green("No pending updates."));
    }
}

// ============================================================================
// 10. `pin`, `unpin`, `skip`, `soak` (Persisted in `StateDb::user_pins`)
// ============================================================================

/// Resolve the current installed version/commit for `query` from the active catalog,
/// falling back to live Flatpak refs when an installed Flatpak lacks a catalogued commit.
pub(crate) fn resolve_installed_pin_version(db: &CatalogDb, query: &str) -> Result<String> {
    let bundle = resolve_app_bundle(db, query)?;
    let installed: Vec<&PackageRecord> =
        bundle.packages.iter().filter(|p| p.is_installed).collect();
    if installed.is_empty() {
        bail!(
            "application '{}' is not installed; install it first or pass an explicit VERSION to pin",
            bundle.app.canonical_id
        );
    }

    if let Some(evr) = installed
        .iter()
        .filter_map(|p| p.installed_evr.as_deref())
        .map(str::trim)
        .find(|evr| !evr.is_empty())
    {
        return Ok(evr.to_string());
    }

    if installed
        .iter()
        .any(|p| p.source_kind == SourceKind::Flatpak)
    {
        let mut targets = vec![
            bundle.app.canonical_id.trim().to_ascii_lowercase(),
            query.trim().to_ascii_lowercase(),
        ];
        targets.extend(
            installed
                .iter()
                .filter(|p| p.source_kind == SourceKind::Flatpak)
                .map(|p| p.pkg_name.trim().to_ascii_lowercase()),
        );
        targets.retain(|t| !t.is_empty());

        if let Ok(refs) = FlatpakBackend::new().list_installed_refs(false) {
            for r in refs {
                let app_id = r.app_id.trim().to_ascii_lowercase();
                let commit = r.commit.trim();
                if !commit.is_empty() && targets.contains(&app_id) {
                    return Ok(commit.chars().take(12).collect());
                }
            }
        }
    }

    bail!(
        "could not determine the installed version for '{}'; pass an explicit VERSION to pin",
        bundle.app.canonical_id
    );
}

fn cmd_pin(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &PinArgs,
) -> Result<BorealExitCode> {
    let val = match &args.version {
        Some(version) => version.clone(),
        None => {
            let db = open_catalog_or_hint(paths)?;
            resolve_installed_pin_version(&db, &args.id)?
        }
    };
    let now = jiff::Timestamp::now().as_second();
    let rec = UserPinRecord {
        pin_id: 0,
        target_kind: "app".to_string(),
        target_key: args.id.clone(),
        pref_kind: "pin_version".to_string(),
        pref_value: val.clone(),
        reason: args.reason.clone(),
        created_at: now,
        expires_at: None,
    };

    if !cli.dry_run {
        let state = StateDb::open(paths)?;
        state.upsert_user_pin(&rec)?;
    }
    if emit_if_structured(&rec, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    println!(
        "{} Pinned {} to version '{}'",
        palette.bold_green(if cli.dry_run { "DRY-RUN:" } else { "PINNED:" }),
        palette.bold(&args.id),
        val
    );
    Ok(BorealExitCode::Success)
}

fn cmd_unpin(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &UnpinArgs,
) -> Result<BorealExitCode> {
    let kinds: &[&str] = match args.kind {
        PinKindArg::Pin => &["pin_version"],
        PinKindArg::Skip => &["skip_update"],
        PinKindArg::Soak => &["soak_days"],
        PinKindArg::All => &["pin_version", "skip_update", "soak_days"],
    };

    let mut removed = Vec::new();
    if !cli.dry_run {
        let state = StateDb::open(paths)?;
        for kind in kinds {
            if state.remove_user_pin("app", &args.id, kind)? {
                removed.push((*kind).to_string());
            }
        }
    }

    if emit_if_structured(
        &serde_json::json!({ "id": args.id, "removed": removed, "dry_run": cli.dry_run }),
        cli.json,
        cli.yaml,
    )? {
        return Ok(BorealExitCode::Success);
    }
    if cli.dry_run {
        println!(
            "{} Would remove {:?} rule(s) for {}",
            palette.cyan("DRY-RUN:"),
            kinds,
            args.id
        );
    } else if removed.is_empty() {
        println!(
            "{} No active pin/skip/soak found for {}",
            palette.dim("INFO:"),
            args.id
        );
    } else {
        println!(
            "{} Removed {} for {}",
            palette.bold_green("UNPINNED:"),
            removed.join(", "),
            palette.bold(&args.id)
        );
    }
    Ok(BorealExitCode::Success)
}

fn cmd_skip(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SkipArgs,
) -> Result<BorealExitCode> {
    let now = jiff::Timestamp::now().as_second();
    let rec = UserPinRecord {
        pin_id: 0,
        target_kind: "app".to_string(),
        target_key: args.id.clone(),
        pref_kind: "skip_update".to_string(),
        pref_value: args.version.clone(),
        reason: args.reason.clone(),
        created_at: now,
        expires_at: None,
    };
    if !cli.dry_run {
        let state = StateDb::open(paths)?;
        state.upsert_user_pin(&rec)?;
    }
    if emit_if_structured(&rec, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    println!(
        "{} Skipping update '{}' for {}",
        palette.bold_green(if cli.dry_run { "DRY-RUN:" } else { "SKIPPING:" }),
        args.version,
        palette.bold(&args.id)
    );
    Ok(BorealExitCode::Success)
}

fn cmd_soak(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SoakArgs,
) -> Result<BorealExitCode> {
    let now = jiff::Timestamp::now().as_second();
    let rec = UserPinRecord {
        pin_id: 0,
        target_kind: "app".to_string(),
        target_key: args.id.clone(),
        pref_kind: "soak_days".to_string(),
        pref_value: args.days.to_string(),
        reason: args.reason.clone(),
        created_at: now,
        expires_at: None,
    };
    if !cli.dry_run {
        let state = StateDb::open(paths)?;
        state.upsert_user_pin(&rec)?;
    }
    if emit_if_structured(&rec, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    println!(
        "{} Set {}-day non-security update soak window for {}",
        palette.bold_green(if cli.dry_run { "DRY-RUN:" } else { "SOAK:" }),
        args.days,
        palette.bold(&args.id)
    );
    Ok(BorealExitCode::Success)
}

// ============================================================================
// 11. `perms` (Flatseal parity via `FlatpakBackend`)
// ============================================================================

fn cmd_perms(cli: &Cli, palette: &Palette, args: &PermsArgs) -> Result<BorealExitCode> {
    let fp = FlatpakBackend::new();
    cmd_perms_with_backend(cli, palette, args, &fp)
}

pub(crate) fn cmd_perms_with_backend(
    cli: &Cli,
    palette: &Palette,
    args: &PermsArgs,
    fp: &FlatpakBackend,
) -> Result<BorealExitCode> {
    match &args.action {
        PermsAction::List { id } => {
            let eff = fp.get_effective_permissions(id)?;
            if emit_if_structured(&eff, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} {} [scope: {}]  │  {}",
                palette.bold_cyan("EFFECTIVE PERMISSIONS:"),
                palette.bold(&eff.app_id),
                eff.scope.as_str(),
                confinement_badge(eff.confinement, palette)
            );
            println!(
                "  Overrides: system={}  user={}",
                yes_no(eff.has_system_override, palette),
                yes_no(eff.has_user_override, palette)
            );
            if !eff.confinement_holes.is_empty() {
                println!("\n  {}", palette.bold_yellow("Static Sandbox Holes:"));
                for h in &eff.confinement_holes {
                    println!("    • {h}");
                }
            }
            println!();
            let headers = ["CATEGORY", "TARGET", "MODE", "RISK", "SOURCE"];
            let rows: Vec<Vec<String>> = eff
                .entries
                .iter()
                .map(|e| {
                    let risk = match e.risk_tier.as_str() {
                        "escape" | "host" => palette.bold_red(&e.risk_tier),
                        "elevated" => palette.bold_yellow(&e.risk_tier),
                        "moderate" => palette.yellow(&e.risk_tier),
                        _ => palette.green(&e.risk_tier),
                    };
                    vec![
                        e.perm_category.clone(),
                        e.perm_target.clone(),
                        e.access_mode.clone(),
                        risk,
                        if e.is_overridden {
                            palette.cyan("user-override")
                        } else {
                            palette.dim(&e.source)
                        },
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows, palette));
            Ok(BorealExitCode::Success)
        }
        PermsAction::Set(set_args) => {
            let PermsSetArgs {
                id,
                filesystem,
                no_filesystem,
                socket,
                no_socket,
                device,
                no_device,
                share,
                no_share,
                env,
                unset_env,
                talk_name,
                own_name,
                no_talk_name,
            } = set_args.as_ref();
            // Reject non-installed app IDs before building/writing any override.
            let _ = fp.get_effective_permissions(id)?;
            let mut diff = PermissionOverrideDiff {
                shared_add: share.clone(),
                shared_remove: no_share.clone(),
                sockets_add: socket.clone(),
                sockets_remove: no_socket.clone(),
                devices_add: device.clone(),
                devices_remove: no_device.clone(),
                filesystems_add: filesystem.clone(),
                filesystems_remove: no_filesystem.clone(),
                env_unset: unset_env.clone(),
                ..Default::default()
            };
            for pair in env {
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| anyhow!("--env expects KEY=VALUE, got '{pair}'"))?;
                diff.env_set.insert(k.to_string(), v.to_string());
            }
            for name in talk_name {
                diff.session_bus_set
                    .insert(name.clone(), "talk".to_string());
            }
            for name in own_name {
                diff.session_bus_set.insert(name.clone(), "own".to_string());
            }
            for name in no_talk_name {
                diff.session_bus_set
                    .insert(name.clone(), "none".to_string());
            }

            if cli.dry_run {
                if emit_if_structured(&diff, cli.json, cli.yaml)? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would apply permission override diff to {}",
                    palette.bold_cyan("DRY-RUN:"),
                    palette.bold(id)
                );
                return Ok(BorealExitCode::Success);
            }

            let written_path = fp.set_user_override(id, &diff)?;
            if emit_if_structured(
                &serde_json::json!({ "app_id": id, "override_path": written_path, "diff": diff }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Updated Flatpak user overrides at {}",
                palette.bold_green("OK:"),
                written_path.display()
            );
            Ok(BorealExitCode::Success)
        }
        PermsAction::Reset { id } => {
            // Reject non-installed app IDs before dry-run or file removal.
            let _ = fp.get_effective_permissions(id)?;
            if cli.dry_run {
                if emit_if_structured(
                    &serde_json::json!({ "app_id": id, "reset": true, "dry_run": true }),
                    cli.json,
                    cli.yaml,
                )? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would reset user overrides for {}",
                    palette.bold_cyan("DRY-RUN:"),
                    palette.bold(id)
                );
                return Ok(BorealExitCode::Success);
            }
            let removed = fp.reset_user_overrides(id)?;
            if emit_if_structured(
                &serde_json::json!({ "app_id": id, "reset": removed }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            if removed {
                println!(
                    "{} Reset user permission overrides for {}",
                    palette.bold_green("OK:"),
                    palette.bold(id)
                );
            } else {
                println!(
                    "{} No user overrides existed for {}",
                    palette.dim("INFO:"),
                    id
                );
            }
            Ok(BorealExitCode::Success)
        }
    }
}

// ============================================================================
// 12. `snapshot` (Warehouse CoW/zstd parity via `FlatpakBackend`)
// ============================================================================

fn cmd_snapshot(cli: &Cli, palette: &Palette, args: &SnapshotArgs) -> Result<BorealExitCode> {
    let fp = FlatpakBackend::new();
    cmd_snapshot_with_backend(cli, palette, args, &fp)
}

pub(crate) fn cmd_snapshot_with_backend(
    cli: &Cli,
    palette: &Palette,
    args: &SnapshotArgs,
    fp: &FlatpakBackend,
) -> Result<BorealExitCode> {
    match &args.action {
        SnapshotAction::Create { id, note } => {
            // Reject non-installed app IDs consistently for both dry-run and real runs.
            let _ = fp.get_effective_permissions(id)?;
            if cli.dry_run {
                if emit_if_structured(
                    &serde_json::json!({ "action": "snapshot_create", "app_id": id, "note": note, "dry_run": true }),
                    cli.json,
                    cli.yaml,
                )? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would create CoW/tar.zst snapshot for ~/.var/app/{}",
                    palette.bold_cyan("DRY-RUN:"),
                    id
                );
                return Ok(BorealExitCode::Success);
            }
            let snap = fp.snapshot_app_data(id, note.as_deref())?;
            if emit_if_structured(&snap, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Snapshot {} created for {} ({:?}, {} -> {})",
                palette.bold_green("SNAPSHOT:"),
                palette.bold(&snap.snapshot_id),
                snap.app_id,
                snap.storage_mode,
                format_bytes(snap.original_bytes),
                format_bytes(snap.snapshot_bytes)
            );
            println!("  Path:    {}", snap.snapshot_dir.display());
            println!("  SHA-256: {}", snap.sha256_digest);
            Ok(BorealExitCode::Success)
        }
        SnapshotAction::List { id } => {
            let snaps = fp.list_snapshots(id.as_deref())?;
            if emit_if_structured(&snaps, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            if snaps.is_empty() {
                println!("{}", palette.dim("No Flatpak snapshots found."));
                return Ok(BorealExitCode::Success);
            }
            let headers = ["SNAPSHOT ID", "APP ID", "CREATED", "MODE", "SIZE", "NOTE"];
            let rows: Vec<Vec<String>> = snaps
                .iter()
                .map(|s| {
                    vec![
                        s.snapshot_id.clone(),
                        s.app_id.clone(),
                        format_timestamp(s.created_at),
                        format!("{:?}", s.storage_mode),
                        format_bytes(s.snapshot_bytes),
                        s.note.clone().unwrap_or_else(|| "-".into()),
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows, palette));
            Ok(BorealExitCode::Success)
        }
        SnapshotAction::Restore { id, snapshot_id } => {
            if cli.dry_run {
                if emit_if_structured(
                    &serde_json::json!({ "action": "snapshot_restore", "app_id": id, "snapshot_id": snapshot_id, "dry_run": true }),
                    cli.json,
                    cli.yaml,
                )? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would restore snapshot {} back into ~/.var/app/{}",
                    palette.bold_cyan("DRY-RUN:"),
                    snapshot_id,
                    id
                );
                return Ok(BorealExitCode::Success);
            }
            fp.restore_snapshot(id, snapshot_id)?;
            if emit_if_structured(
                &serde_json::json!({ "restored": snapshot_id, "app_id": id }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Restored snapshot {} into ~/.var/app/{}",
                palette.bold_green("OK:"),
                palette.bold(snapshot_id),
                id
            );
            Ok(BorealExitCode::Success)
        }
    }
}

// ============================================================================
// 13. `rollback`
// ============================================================================

async fn cmd_rollback(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &RollbackArgs,
) -> Result<BorealExitCode> {
    if args.os {
        let host = HostProbe::detect().await;
        if host.mode == HostMode::Unsupported {
            let message = "OS rollback is unsupported on non-Fedora hosts: this system has no \
                           Atomic rpm-ostree/bootc deployment backend and no Fedora Btrfs Snapper \
                           OS snapshot rollback. Use your distro's own snapshot tooling or \
                           `boreal snapshot` for Flatpak app data.";
            if emit_if_structured(
                &serde_json::json!({
                    "mode": "unsupported",
                    "os_rollback_supported": false,
                    "error": message,
                }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Error);
            }
            eprintln!("{} {message}", palette.bold_yellow("UNSUPPORTED:"));
            return Ok(BorealExitCode::Error);
        }
        if host.mode == HostMode::MutableFedora {
            let layout = LayoutProbe::detect();
            if emit_if_structured(
                &serde_json::json!({
                    "mode": "mutable_fedora",
                    "snapshot_support": layout,
                    "os_rollback_supported": matches!(layout, SystemSnapshotSupport::VerifiedUnifiedBtrfs { .. }),
                }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            match layout {
                SystemSnapshotSupport::UnsafeSplitBoot {
                    root_fstype,
                    boot_fstype,
                    reason,
                } => {
                    println!(
                        "{} OS rollback is intentionally disabled on this split-boot host (/ = {}, /boot = {}).",
                        palette.bold_yellow("UNSAFE SPLIT-BOOT:"),
                        root_fstype,
                        boot_fstype
                    );
                    println!("  {reason}");
                    println!(
                        "  Use `boreal history` + `boreal undo <tx-id>` for RPM rollbacks, or `boreal snapshot` for Flatpak app data."
                    );
                }
                other => {
                    println!("Host OS snapshot support: {other:?}");
                }
            }
            return Ok(BorealExitCode::Success);
        }

        let atomic = AtomicBackend::new(matches!(
            host.mode,
            HostMode::AtomicBootc | HostMode::UniversalBlue
        ));
        let status = atomic.status().await?;
        if cli.dry_run || !cli.yes {
            if emit_if_structured(&status, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Atomic deployments ({}):",
                palette.bold_cyan("OS DEPLOYMENTS:"),
                status.backend
            );
            let headers = ["STATE", "VERSION", "IMAGE / ORIGIN", "PINNED", "ID"];
            let rows: Vec<Vec<String>> = status
                .deployments
                .iter()
                .map(|d| {
                    let st = if d.booted {
                        palette.bold_green("booted")
                    } else if d.staged {
                        palette.bold_yellow("staged")
                    } else if d.rollback {
                        palette.cyan("rollback")
                    } else {
                        palette.dim("stored")
                    };
                    vec![
                        st,
                        d.version.clone().unwrap_or_else(|| "-".into()),
                        d.image_ref
                            .clone()
                            .or_else(|| d.origin.clone())
                            .unwrap_or_else(|| "-".into()),
                        if d.pinned { "yes".into() } else { "no".into() },
                        truncate_ellipsis(&d.id, 16),
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows, palette));
            println!(
                "\n{}",
                palette.dim("Re-run with `--os --yes` (without --dry-run) to trigger rollback.")
            );
            return Ok(BorealExitCode::Success);
        }

        let job = atomic.rollback().await?;
        if emit_if_structured(
            &serde_json::json!({ "backend": status.backend, "rollback_job": job }),
            cli.json,
            cli.yaml,
        )? {
            return Ok(BorealExitCode::RebootRequired);
        }
        println!(
            "{} Staged Atomic OS rollback ({job}). Reboot to activate.",
            palette.bold_green("OK:")
        );
        return Ok(BorealExitCode::RebootRequired);
    }

    let id = args
        .id
        .as_deref()
        .ok_or_else(|| anyhow!("specify an app <ID> or pass `--os` for Atomic OS rollback"))?;

    let fp = FlatpakBackend::new();
    let installed = fp.list_installed_refs(false).unwrap_or_default();
    let found = installed.iter().find(|r| r.app_id.eq_ignore_ascii_case(id));
    let app_id = found.map(|r| r.app_id.as_str()).unwrap_or(id);
    let scope = args
        .scope
        .map(InstallScope::from)
        .or_else(|| found.map(|r| r.scope))
        .unwrap_or(InstallScope::System);
    let remote = args
        .remote
        .as_deref()
        .or_else(|| found.map(|r| r.origin.as_str()))
        .unwrap_or("flathub");
    let ref_str = found
        .map(|r| format!("app/{}/{}/{}", r.app_id, r.arch, r.branch))
        .unwrap_or_else(|| app_id.to_string());

    if let Some(commit) = &args.commit {
        if cli.dry_run {
            let preview = serde_json::json!({
                "action": "flatpak_rollback",
                "app_id": app_id,
                "remote": remote,
                "scope": scope.as_str(),
                "commit": commit,
                "dry_run": true,
            });
            if emit_if_structured(&preview, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Would roll back {} ({}, {}) to commit {} and record auto-mask",
                palette.bold_cyan("DRY-RUN:"),
                palette.bold(app_id),
                remote,
                scope.as_str(),
                commit
            );
            return Ok(BorealExitCode::Success);
        }
        fp.rollback_commit(scope, remote, &ref_str, commit).await?;
        let state = StateDb::open(paths)?;
        state.upsert_auto_mask(&AutoMaskRecord {
            id: 0,
            backend_id: "flatpak".to_string(),
            app_id: app_id.to_string(),
            pinned_commit: commit.clone(),
            blocked_version: found
                .map(|r| r.commit.clone())
                .unwrap_or_else(|| "previous".to_string()),
            created_at: jiff::Timestamp::now().as_second(),
        })?;
        if emit_if_structured(
            &serde_json::json!({ "rolled_back": app_id, "commit": commit, "auto_masked": true }),
            cli.json,
            cli.yaml,
        )? {
            return Ok(BorealExitCode::Success);
        }
        println!(
            "{} Rolled back {} to commit {} (auto-masked against immediate re-upgrade)",
            palette.bold_green("OK:"),
            palette.bold(app_id),
            commit
        );
        return Ok(BorealExitCode::Success);
    }

    // List historical commits
    let commits = fp.list_commit_log(scope, remote, &ref_str).await?;
    if emit_if_structured(&commits, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    if commits.is_empty() {
        println!(
            "{} No commit log available for {} on '{}'. (Fedora OCI remotes do not retain history; migrate to Flathub for rollbacks.)",
            palette.yellow("INFO:"),
            app_id,
            remote
        );
        return Ok(BorealExitCode::Success);
    }
    println!(
        "{} Commit history for {} ({}):",
        palette.bold_cyan("ROLLBACK LOG:"),
        palette.bold(app_id),
        remote
    );
    let headers = ["COMMIT", "DATE", "SUBJECT"];
    let rows: Vec<Vec<String>> = commits
        .iter()
        .take(20)
        .map(|c| {
            vec![
                truncate_ellipsis(&c.commit, 16),
                c.date.clone(),
                truncate_ellipsis(&c.subject, 52),
            ]
        })
        .collect();
    print!("{}", render_table(&headers, &rows, palette));
    println!(
        "\nRun `boreal rollback {} --commit <HASH>` to deploy a historical build.",
        app_id
    );
    Ok(BorealExitCode::Success)
}

// ============================================================================
// 14. `storage` & `clean`
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageAuditReport {
    pub orphaned_var_app_count: usize,
    pub orphaned_var_app_bytes: u64,
    pub orphans: Vec<boreal_backends::OrphanedAppData>,
    pub duplicate_runtimes_count: usize,
    pub duplicate_runtimes_wasted_bytes: u64,
    pub duplicate_runtimes: Vec<boreal_backends::DuplicateRuntimeCost>,
    pub snapshots_count: usize,
    pub snapshots_bytes: u64,
    pub managed_appimages_count: usize,
    pub managed_appimages_bytes: u64,
    pub dnf5_cache_bytes: u64,
    pub boreal_media_cache_bytes: u64,
    pub boreal_catalog_cache_bytes: u64,
    pub boreal_downloads_bytes: u64,
    pub total_reclaimable_bytes: u64,
}

fn is_catalog_db_file_name(name: &str) -> bool {
    name.starts_with("catalog.g")
        && (name.ends_with(".db") || name.ends_with(".db-wal") || name.ends_with(".db-shm"))
}

/// Bytes used by catalog databases (`catalog.g*.db` plus the resolved `catalog.current`),
/// excluding `media/` and `downloads/`.
fn catalog_db_bytes(paths: &BorealPaths) -> u64 {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&paths.cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_catalog_db_file_name(name) {
                files.push(entry.path());
            }
        }
    }
    if let Ok(target) = std::fs::canonicalize(paths.catalog_current()) {
        files.push(target);
    }
    files.sort();
    files.dedup();
    files
        .into_iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

pub async fn collect_storage_audit(paths: &BorealPaths) -> StorageAuditReport {
    let fp = FlatpakBackend::new();
    let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
    let orphaned_var_app_bytes: u64 = orphans.iter().map(|o| o.bytes).sum();
    let dup = fp.calculate_cross_scope_runtime_cost().unwrap_or(
        boreal_backends::CrossScopeRuntimeReport {
            duplicates: Vec::new(),
            total_wasted_bytes: 0,
        },
    );
    let snaps = fp.list_snapshots(None).unwrap_or_default();
    let snapshots_bytes: u64 = snaps.iter().map(|s| s.snapshot_bytes).sum();

    let ai =
        LocalAppImageBackend::with_dirs(paths.appimages_dir(), paths.data_dir.join("applications"));
    let managed_ais = ai.list_managed().await.unwrap_or_default();
    let managed_appimages_bytes: u64 = managed_ais.iter().map(|m| m.disk_bytes).sum();

    let dnf5_cache_bytes = dir_bytes(Path::new("/var/cache/libdnf5"));
    let boreal_media_cache_bytes = dir_bytes(&paths.media_cache_dir());
    let boreal_catalog_cache_bytes = catalog_db_bytes(paths);
    let boreal_downloads_bytes = dir_bytes(&paths.cache_dir.join("downloads"));

    let total_reclaimable_bytes = orphaned_var_app_bytes
        .saturating_add(dup.total_wasted_bytes)
        .saturating_add(boreal_media_cache_bytes);

    StorageAuditReport {
        orphaned_var_app_count: orphans.len(),
        orphaned_var_app_bytes,
        orphans,
        duplicate_runtimes_count: dup.duplicates.len(),
        duplicate_runtimes_wasted_bytes: dup.total_wasted_bytes,
        duplicate_runtimes: dup.duplicates,
        snapshots_count: snaps.len(),
        snapshots_bytes,
        managed_appimages_count: managed_ais.len(),
        managed_appimages_bytes,
        dnf5_cache_bytes,
        boreal_media_cache_bytes,
        boreal_catalog_cache_bytes,
        boreal_downloads_bytes,
        total_reclaimable_bytes,
    }
}

async fn cmd_storage(cli: &Cli, paths: &BorealPaths, palette: &Palette) -> Result<BorealExitCode> {
    let audit = collect_storage_audit(paths).await;
    if emit_if_structured(&audit, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!("{}", palette.bold_cyan("BOREAL STORAGE & DISK AUDIT"));
    println!();
    let headers = ["CATEGORY", "COUNT", "DISK USAGE", "NOTES"];
    let rows = vec![
        vec![
            "Orphaned ~/.var/app Data".into(),
            audit.orphaned_var_app_count.to_string(),
            format_bytes(audit.orphaned_var_app_bytes),
            "Residual user data from uninstalled Flatpaks".into(),
        ],
        vec![
            "Cross-Scope Duplicate Runtimes".into(),
            audit.duplicate_runtimes_count.to_string(),
            format_bytes(audit.duplicate_runtimes_wasted_bytes),
            "Same Flatpak runtime installed in both System & User".into(),
        ],
        vec![
            "Flatpak App-Data Snapshots".into(),
            audit.snapshots_count.to_string(),
            format_bytes(audit.snapshots_bytes),
            "Warehouse CoW/tar.zst backups".into(),
        ],
        vec![
            "Managed AppImages".into(),
            audit.managed_appimages_count.to_string(),
            format_bytes(audit.managed_appimages_bytes),
            paths.appimages_dir().display().to_string(),
        ],
        vec![
            "DNF5 System Cache".into(),
            "-".into(),
            format_bytes(audit.dnf5_cache_bytes),
            "/var/cache/libdnf5".into(),
        ],
        vec![
            "Boreal Media Cache".into(),
            "-".into(),
            format_bytes(audit.boreal_media_cache_bytes),
            paths.media_cache_dir().display().to_string(),
        ],
        vec![
            "Boreal Catalog DB Cache".into(),
            "-".into(),
            format_bytes(audit.boreal_catalog_cache_bytes),
            paths.cache_dir.display().to_string(),
        ],
        vec![
            "Boreal Downloads (removable)".into(),
            "-".into(),
            format_bytes(audit.boreal_downloads_bytes),
            paths.cache_dir.join("downloads").display().to_string(),
        ],
    ];
    print!("{}", render_table(&headers, &rows, palette));

    if !audit.orphans.is_empty() {
        println!(
            "\n{}",
            palette.bold_yellow("Largest Orphaned ~/.var/app Directories:")
        );
        for o in audit.orphans.iter().take(10) {
            println!(
                "  • {:<42} {:>10}  ({} files)",
                o.app_id,
                format_bytes(o.bytes),
                o.file_count
            );
        }
    }

    if !audit.duplicate_runtimes.is_empty() {
        println!(
            "\n{}",
            palette.bold_yellow("Cross-Scope Duplicate Flatpak Runtimes:")
        );
        for d in audit.duplicate_runtimes.iter().take(10) {
            println!(
                "  • {}/{}/{}  wasted ~{} (sys: {}, user: {})",
                d.runtime_id,
                d.arch,
                d.branch,
                format_bytes(d.wasted_bytes),
                format_bytes(d.system_bytes),
                format_bytes(d.user_bytes)
            );
        }
    }

    println!(
        "\nEstimated easily reclaimable user space: {}",
        palette.bold_green(&format_bytes(audit.total_reclaimable_bytes))
    );
    Ok(BorealExitCode::Success)
}

async fn cmd_clean(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &CleanArgs,
) -> Result<BorealExitCode> {
    let any_explicit = args.unused_runtimes || args.orphans || args.cache;
    let do_runtimes = args.unused_runtimes || !any_explicit;
    let do_orphans = args.orphans || !any_explicit;
    let do_cache = args.cache || !any_explicit;

    let fp = FlatpakBackend::new();
    let mut actions = Vec::new();
    let mut freed_bytes = 0u64;

    if do_orphans {
        let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
        for o in orphans {
            if cli.dry_run || !cli.yes {
                actions.push(format!(
                    "Would remove orphan {} ({})",
                    o.path.display(),
                    format_bytes(o.bytes)
                ));
            } else {
                std::fs::remove_dir_all(&o.path)?;
                freed_bytes = freed_bytes.saturating_add(o.bytes);
                actions.push(format!(
                    "Removed orphan {} ({})",
                    o.app_id,
                    format_bytes(o.bytes)
                ));
            }
        }
    }

    if do_cache {
        let media_dir = paths.media_cache_dir();
        let media_bytes = dir_bytes(&media_dir);
        if cli.dry_run {
            actions.push(format!(
                "Would purge Boreal media cache at {} ({})",
                media_dir.display(),
                format_bytes(media_bytes)
            ));
        } else {
            if let Ok(state) = StateDb::open(paths) {
                let _ = state.evict_media_lru(0);
            }
            if media_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&media_dir);
                let _ = std::fs::create_dir_all(&media_dir);
            }
            freed_bytes = freed_bytes.saturating_add(media_bytes);
            actions.push(format!(
                "Purged Boreal media cache ({})",
                format_bytes(media_bytes)
            ));
        }
    }

    if do_runtimes {
        if cli.dry_run {
            actions.push(
                "Would run `flatpak uninstall --system --unused` and `--user --unused`".into(),
            );
        } else {
            for scope in [InstallScope::System, InstallScope::User] {
                if let Ok(out) = fp.uninstall_unused(scope).await {
                    let trimmed = out.trim();
                    actions.push(format!(
                        "Pruned unused {} Flatpak runtimes{}",
                        scope.as_str(),
                        if trimmed.is_empty() {
                            String::new()
                        } else {
                            format!(": {trimmed}")
                        }
                    ));
                }
            }
        }
    }

    let report = serde_json::json!({
        "dry_run": cli.dry_run,
        "freed_bytes": freed_bytes,
        "actions": actions,
    });
    if emit_if_structured(&report, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{}",
        palette.bold_cyan(if cli.dry_run {
            "CLEANUP PREVIEW (DRY-RUN)"
        } else {
            "CLEANUP SUMMARY"
        })
    );
    if actions.is_empty() {
        println!("  {}", palette.green("Nothing to clean."));
    } else {
        for a in &actions {
            println!("  • {a}");
        }
    }
    if !cli.dry_run {
        println!(
            "\nReclaimed: {}",
            palette.bold_green(&format_bytes(freed_bytes))
        );
    } else if do_orphans && !cli.yes {
        println!(
            "\n{}",
            palette.dim(
                "Pass `--yes` (without `--dry-run`) to delete orphaned ~/.var/app directories."
            )
        );
    }
    Ok(BorealExitCode::Success)
}

// ============================================================================
// 15. `history` & `undo`
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedHistoryRow {
    pub source: String,
    pub id: String,
    pub timestamp: i64,
    pub status: String,
    pub description: String,
    pub items_count: usize,
}

pub async fn collect_unified_history(paths: &BorealPaths, limit: usize) -> Vec<UnifiedHistoryRow> {
    let mut rows = Vec::new();

    // Live DNF5 history entries
    let dnf = Dnf5Backend::new();
    if let Ok(entries) = dnf.list_history_entries(limit).await {
        for e in entries {
            rows.push(dnf_history_to_row(&e));
        }
    }

    // Durable Boreal StateDb transaction journal
    if let Ok(state) = StateDb::open(paths)
        && let Ok(txs) = state.list_transactions(limit)
    {
        for tx in txs {
            rows.push(tx_record_to_row(&tx));
        }
    }

    rows.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
    rows.truncate(limit);
    rows
}

fn dnf_history_to_row(e: &HistoryEntry) -> UnifiedHistoryRow {
    UnifiedHistoryRow {
        source: "dnf5".to_string(),
        id: e.id.to_string(),
        timestamp: e.start_time,
        status: e.status.clone(),
        description: if e.description.is_empty() {
            format!("dnf5 transaction #{}", e.id)
        } else {
            e.description.clone()
        },
        items_count: e.changes.len(),
    }
}

fn tx_record_to_row(tx: &TxRecord) -> UnifiedHistoryRow {
    UnifiedHistoryRow {
        source: format!("boreal:{}", tx.backend),
        id: tx.tx_id.clone(),
        timestamp: tx.created_at,
        status: tx.state.as_str().to_string(),
        description: format!("{} {}", tx.operation, tx.targets_json),
        items_count: 1,
    }
}

async fn cmd_history(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &HistoryArgs,
) -> Result<BorealExitCode> {
    let rows = collect_unified_history(paths, args.limit).await;
    if emit_if_structured(&rows, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    if rows.is_empty() {
        println!("{}", palette.dim("No transaction history entries found."));
        return Ok(BorealExitCode::Success);
    }

    let headers = [
        "ID",
        "SOURCE",
        "TIMESTAMP",
        "STATUS",
        "ITEMS",
        "DESCRIPTION",
    ];
    let table_rows = history_table_rows(&rows, palette);
    print!("{}", render_table(&headers, &table_rows, palette));
    Ok(BorealExitCode::Success)
}

pub(crate) fn history_table_rows(
    rows: &[UnifiedHistoryRow],
    palette: &Palette,
) -> Vec<Vec<String>> {
    rows.iter()
        .map(|r| {
            let st = match r.status.to_ascii_lowercase().as_str() {
                "ok" | "committed" | "done" => palette.green(&r.status),
                "failed" | "error" => palette.bold_red(&r.status),
                _ => palette.yellow(&r.status),
            };
            vec![
                r.id.clone(),
                r.source.clone(),
                format_timestamp(r.timestamp),
                st,
                r.items_count.to_string(),
                truncate_ellipsis(&r.description, 52),
            ]
        })
        .collect()
}

/// Resolve a `boreal history` transaction ID to a numeric DNF5 history ID.
///
/// Boreal journal IDs (`gui-*`) are accepted by the CLI parser and reported with a clear
/// explanation instead of clap's `invalid digit found in string`; numeric IDs proceed to DNF5.
pub(crate) fn resolve_undo_history_id(tx_id: &str, paths: &BorealPaths) -> Result<u64> {
    let tx_id = tx_id.trim();
    if let Ok(id) = tx_id.parse::<u64>() {
        return Ok(id);
    }
    let state =
        StateDb::open(paths).map_err(|e| anyhow!("cannot open Boreal transaction journal: {e}"))?;
    if let Some(tx) = state.get_tx(tx_id)? {
        let hint = if tx.backend.eq_ignore_ascii_case("dnf5") {
            " If DNF5 recorded this operation, its numeric ID is listed as a `dnf5` row in `boreal history` (or via `dnf5 history list`)."
        } else {
            ""
        };
        bail!(
            "transaction '{tx_id}' is a Boreal {} journal entry ({} {}, state: {}); `boreal undo` only supports numeric DNF5 history IDs.{hint}",
            tx.backend,
            tx.operation,
            tx.targets_json,
            tx.state.as_str()
        );
    }
    bail!(
        "transaction '{tx_id}' is not a numeric DNF5 history ID and was not found in the Boreal transaction journal (run `boreal history` to list transactions)"
    );
}

async fn cmd_undo(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &UndoArgs,
) -> Result<BorealExitCode> {
    let history_id = resolve_undo_history_id(&args.tx_id, paths)?;
    let dnf = Dnf5Backend::new();
    let plan = dnf.plan_undo(history_id).await?;

    if emit_if_structured(&plan, cli.json, cli.yaml)? {
        return Ok(match plan.feasibility {
            UndoFeasibility::BlockedProtectedPackage => BorealExitCode::TrustPolicyBlocked,
            _ => BorealExitCode::Success,
        });
    }

    println!(
        "{} DNF5 transaction #{}",
        palette.bold_cyan("UNDO PLAN:"),
        plan.history_id
    );
    let feas_str = match plan.feasibility {
        UndoFeasibility::FeasibleClean => palette.bold_green("Feasible (Clean)"),
        UndoFeasibility::FeasibleWithRemovals => palette.yellow("Feasible (With Removals)"),
        UndoFeasibility::UnavailablePrunedFromRepo => {
            palette.bold_yellow("Partially Unavailable (Old EVRs Pruned From Rolling Repo)")
        }
        UndoFeasibility::BlockedProtectedPackage => {
            palette.bold_red("BLOCKED (Protected Core System Package)")
        }
        UndoFeasibility::Unknown => palette.dim("Unknown"),
    };
    println!("  Feasibility: {feas_str}");
    println!("  Summary:     {}", plan.summary);
    if !plan.blocked_protected.is_empty() {
        println!(
            "  Protected:   {}",
            palette.bold_red(&plan.blocked_protected.join(", "))
        );
        return Ok(BorealExitCode::TrustPolicyBlocked);
    }
    if !plan.recommended_flags.is_empty() {
        println!(
            "  Recommended: dnf5 history undo {} {}",
            plan.recommended_flags.join(" "),
            plan.history_id
        );
    }

    if !cli.dry_run && cli.yes {
        let mut dnf_args = vec!["history".to_string(), "undo".to_string(), "-y".to_string()];
        dnf_args.extend(plan.recommended_flags.clone());
        dnf_args.push("--".to_string());
        dnf_args.push(plan.history_id.to_string());
        run_sudo_dnf5_cli(&dnf_args).await?;
        println!(
            "{} Undid DNF5 transaction #{}",
            palette.bold_green("OK:"),
            plan.history_id
        );
    } else if !cli.dry_run {
        println!(
            "\n{}",
            palette.dim("Dry-run plan only. Pass `--yes` to execute `dnf5 history undo`.")
        );
    }

    Ok(BorealExitCode::Success)
}

// ============================================================================
// 16. `blueprint` (`export`, `diff`, `apply`)
// ============================================================================

/// Collect live workstation state into both a canonical [`Blueprint`] and [`LiveSystemState`].
pub async fn collect_live_blueprint_and_state(
    paths: &BorealPaths,
    name: Option<&str>,
) -> (Blueprint, LiveSystemState) {
    let fp = FlatpakBackend::new();
    collect_live_blueprint_and_state_with_flatpak(paths, name, &fp).await
}

/// Testable variant of [`collect_live_blueprint_and_state`] with an injected Flatpak backend.
pub(crate) async fn collect_live_blueprint_and_state_with_flatpak(
    paths: &BorealPaths,
    name: Option<&str>,
    fp: &FlatpakBackend,
) -> (Blueprint, LiveSystemState) {
    let host = HostProbe::detect().await;
    let dev = DevToolsBackend::new();
    let ai =
        LocalAppImageBackend::with_dirs(paths.appimages_dir(), paths.data_dir.join("applications"));

    let mut repositories = BTreeMap::new();
    for r in Dnf5Backend::scan_repo_files() {
        repositories.insert(r.id, r.enabled);
    }
    if let Ok(remotes) = fp.list_remotes_sync() {
        for r in remotes {
            repositories.insert(r.id, r.enabled);
        }
    }

    let mut apps = Vec::new();
    let mut live_apps = BTreeMap::new();

    // 1. Live installed Flatpaks + effective permissions (whether or not a user override exists)
    if let Ok(fp_refs) = fp.list_installed_refs(false) {
        for r in fp_refs {
            let mut perms = BlueprintPermissions::default();
            if let Ok(eff) = fp.get_effective_permissions(&r.app_id) {
                perms.filesystems = eff.effective.filesystems.into_iter().collect();
                perms.sockets = eff.effective.sockets.into_iter().collect();
                perms.env = eff.effective.environment;
            }
            live_apps.insert(
                r.app_id.clone(),
                LiveAppState {
                    canonical_id: r.app_id.clone(),
                    source: r.origin.clone(),
                    scope: Some(r.scope.as_str().to_string()),
                    trust_tier: None,
                    installed_commit: Some(r.commit.clone()),
                    permissions: perms.clone(),
                    addons: Vec::new(),
                },
            );
            apps.push(BlueprintApp {
                id: r.app_id,
                source: r.origin,
                scope: Some(r.scope.as_str().to_string()),
                verify_tier_min: None,
                pin_commit: None,
                permissions: perms,
                addons: Vec::new(),
            });
        }
    }

    // 2. Installed user-facing apps & explicit CLI tools from CatalogDb if available
    let mut cli_set = BTreeSet::new();
    let mut cli_tools = Vec::new();
    if let Ok(db) = CatalogDb::open_current(paths)
        && let Ok(installed_apps) = db.list_installed_apps()
    {
        for app in installed_apps {
            // Runtimes, libraries, addons, fonts, input methods, shell extensions and
            // meta-groups are not standalone user-facing applications.
            if !matches!(
                app.app_kind,
                AppKind::Desktop | AppKind::Console | AppKind::CliCurated | AppKind::CliTool
            ) {
                continue;
            }
            let pkgs = db.get_packages_for_app(app.app_id).unwrap_or_default();
            let installed_pkg = pkgs.iter().find(|p| p.is_installed);
            let is_flatpak_pkg =
                installed_pkg.is_some_and(|p| p.source_kind == SourceKind::Flatpak);
            let live_has_app = live_apps
                .keys()
                .any(|k| k.eq_ignore_ascii_case(&app.canonical_id));
            if matches!(app.app_kind, AppKind::CliCurated | AppKind::CliTool) {
                // Flatpak console/CLI apps belong to `apps` (from live Flatpak refs), never
                // to Homebrew-backed `cli_tools`.
                if is_flatpak_pkg || live_has_app {
                    continue;
                }
                let tool_name = installed_pkg
                    .map(|p| p.pkg_name.clone())
                    .unwrap_or_else(|| app.canonical_id.clone());
                let atomic_backend = installed_pkg.and_then(|p| {
                    let is_homebrew = p.source_kind == SourceKind::Homebrew
                        || p.origin.eq_ignore_ascii_case("homebrew")
                        || p.origin.eq_ignore_ascii_case("homebrew-core");
                    (is_homebrew && host.has_homebrew).then(|| "homebrew".to_string())
                });
                if cli_set.insert(tool_name.clone()) {
                    cli_tools.push(BlueprintCliTool {
                        name: tool_name,
                        atomic_backend,
                    });
                }
            } else if !live_has_app
                && !apps
                    .iter()
                    .any(|a| a.id.eq_ignore_ascii_case(&app.canonical_id))
                && let Some(pkg) = installed_pkg
            {
                live_apps.insert(
                    app.canonical_id.clone(),
                    LiveAppState {
                        canonical_id: app.canonical_id.clone(),
                        source: pkg.origin.clone(),
                        scope: Some(pkg.scope.as_str().to_string()),
                        trust_tier: Some(app.trust_tier),
                        installed_commit: pkg.installed_evr.clone(),
                        permissions: BlueprintPermissions::default(),
                        addons: Vec::new(),
                    },
                );
                apps.push(BlueprintApp {
                    id: app.canonical_id,
                    source: pkg.origin.clone(),
                    scope: Some(pkg.scope.as_str().to_string()),
                    verify_tier_min: Some(app.trust_tier.as_i64() as u8),
                    pin_commit: None,
                    permissions: BlueprintPermissions::default(),
                    addons: Vec::new(),
                });
            }
        }
    }

    // 3. Installed Homebrew / mise CLI tools
    if let Ok(tools) = dev.list_installed_tools().await {
        for t in tools {
            if cli_set.insert(t.name.clone()) {
                cli_tools.push(BlueprintCliTool {
                    name: t.name,
                    atomic_backend: Some(t.provider),
                });
            }
        }
    }

    // 4. Managed AppImages
    let mut appimages = Vec::new();
    let mut live_appimages = BTreeMap::new();
    if let Ok(managed) = ai.list_managed().await {
        for m in managed {
            live_appimages.insert(m.name.clone(), m.sha256_hex.clone());
            appimages.push(BlueprintAppImage {
                name: m.name,
                source: m.binary_path.display().to_string(),
                verify_sha256: true,
                update_strategy: None,
            });
        }
    }

    let os_mode = match host.mode {
        HostMode::MutableFedora => "mutable",
        HostMode::AtomicRpmOstree => "atomic-rpm-ostree",
        HostMode::AtomicBootc => "atomic-bootc",
        HostMode::UniversalBlue => "universal-blue",
        HostMode::Unsupported => "unsupported",
    };

    let bp = Blueprint {
        schema_version: 1,
        name: name
            .map(str::to_string)
            .unwrap_or_else(|| format!("{} {} Workstation", host.os_name, host.version_id)),
        profile: BlueprintProfile {
            os_mode: os_mode.to_string(),
            soak_days_non_security: 0,
            apply_security_cves_immediately: true,
            prefer_wayland_native: host.is_wayland,
        },
        repositories: repositories.clone(),
        apps,
        cli_tools,
        appimages,
    };

    let live = LiveSystemState {
        installed_apps: live_apps,
        installed_cli_tools: cli_set,
        installed_appimages: live_appimages,
        enabled_repos: repositories,
    };

    (bp, live)
}

/// Pure testable blueprint diff helper returning `(Blueprint, BlueprintDrift, warnings)`.
pub fn evaluate_blueprint_yaml(
    yaml: &str,
    live: &LiveSystemState,
    origin: BlueprintOrigin,
) -> std::result::Result<(Blueprint, boreal_core::BlueprintDrift, Vec<String>), BlueprintError> {
    let bp = from_yaml(yaml)?;
    let warnings = validate_blueprint(&bp, origin)?;
    let drift = audit_drift(&bp, live);
    Ok((bp, drift, warnings))
}

async fn cmd_blueprint(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &BlueprintArgs,
) -> Result<BorealExitCode> {
    match &args.action {
        BlueprintAction::Export { file, name } => {
            let (bp, _live) = collect_live_blueprint_and_state(paths, name.as_deref()).await;
            let content = if cli.json {
                serde_json::to_string_pretty(&bp)?
            } else {
                to_yaml(&bp)?
            };

            if let Some(out_path) = file {
                if !cli.dry_run {
                    std::fs::write(out_path, &content)?;
                }
                if !cli.quiet {
                    println!(
                        "{} Exported blueprint ({} apps, {} CLI tools, {} repos) -> {}",
                        palette.bold_green(if cli.dry_run { "DRY-RUN:" } else { "EXPORTED:" }),
                        bp.apps.len(),
                        bp.cli_tools.len(),
                        bp.repositories.len(),
                        out_path.display()
                    );
                }
            } else {
                print!("{content}");
            }
            Ok(BorealExitCode::Success)
        }
        BlueprintAction::Diff { file } => {
            let raw = std::fs::read_to_string(file)
                .with_context(|| format!("failed to read blueprint {}", file.display()))?;
            let (_live_bp, live) = collect_live_blueprint_and_state(paths, None).await;
            let (bp, drift, val_warnings) =
                match evaluate_blueprint_yaml(&raw, &live, BlueprintOrigin::LocalFile) {
                    Ok(v) => v,
                    Err(BlueprintError::SecurityViolation(msg)) => {
                        eprintln!("{} {msg}", palette.bold_red("SECURITY POLICY BLOCKED:"));
                        return Ok(BorealExitCode::TrustPolicyBlocked);
                    }
                    Err(e) => return Err(e.into()),
                };

            let exit = if drift.is_converged() {
                BorealExitCode::Success
            } else {
                BorealExitCode::BlueprintDrift
            };

            if emit_if_structured(
                &serde_json::json!({
                    "blueprint": bp.name,
                    "converged": drift.is_converged(),
                    "validation_warnings": val_warnings,
                    "drift": drift,
                }),
                cli.json,
                cli.yaml,
            )? {
                return Ok(exit);
            }

            print_blueprint_drift(&bp.name, &drift, &val_warnings, palette);
            Ok(exit)
        }
        BlueprintAction::Apply { file } => {
            let opts = crate::blueprint_apply::BlueprintApplyOptions {
                dry_run: cli.dry_run,
                yes: cli.yes,
                json: cli.json,
                yaml: cli.yaml,
                quiet: cli.quiet,
                no_color: cli.no_color,
            };
            let target = file.to_string_lossy();
            crate::blueprint_apply::apply_blueprint(&target, &opts, paths).await
        }
    }
}

fn print_blueprint_drift(
    name: &str,
    drift: &boreal_core::BlueprintDrift,
    val_warnings: &[String],
    palette: &Palette,
) {
    if drift.is_converged() {
        println!(
            "{} Blueprint '{}' matches live workstation state.",
            palette.bold_green("CONVERGED:"),
            name
        );
    } else {
        println!(
            "{} Drift detected against blueprint '{}':",
            palette.bold_yellow("DRIFT DETECTED:"),
            name
        );
    }

    if !drift.missing_apps.is_empty() {
        println!(
            "\n  {} ({}):",
            palette.bold("Missing Apps"),
            drift.missing_apps.len()
        );
        for a in &drift.missing_apps {
            println!("    + {} ({})", a.id, a.source);
        }
    }
    if !drift.source_mismatches.is_empty() {
        println!("\n  {}:", palette.bold("Source Mismatches"));
        for m in &drift.source_mismatches {
            println!(
                "    ~ {}: live '{}' ≠ desired '{}'",
                m.app_id, m.live_source, m.desired_source
            );
        }
    }
    if !drift.missing_cli_tools.is_empty() {
        println!(
            "\n  {} ({}):",
            palette.bold("Missing CLI Tools"),
            drift.missing_cli_tools.len()
        );
        for c in &drift.missing_cli_tools {
            println!("    + {}", c.name);
        }
    }
    if !drift.missing_appimages.is_empty() {
        println!("\n  {}:", palette.bold("Missing AppImages"));
        for a in &drift.missing_appimages {
            println!("    + {} ({})", a.name, a.source);
        }
    }
    if !drift.permission_drift.is_empty() {
        println!("\n  {}:", palette.bold("Permission Drift"));
        for p in &drift.permission_drift {
            println!(
                "    ~ {}: +fs={:?} -fs={:?} +sock={:?} -sock={:?}",
                p.app_id,
                p.missing_filesystems,
                p.extra_filesystems,
                p.missing_sockets,
                p.extra_sockets
            );
        }
    }
    if !drift.repo_drift.is_empty() {
        println!("\n  {}:", palette.bold("Repository Drift"));
        for r in &drift.repo_drift {
            println!(
                "    ~ {}: desired={} live={:?}",
                r.repo_id, r.desired_enabled, r.live_enabled
            );
        }
    }
    if !drift.extra_apps.is_empty() {
        println!(
            "\n  {} ({}): {}",
            palette.dim("Extra Undeclared Apps"),
            drift.extra_apps.len(),
            truncate_ellipsis(&drift.extra_apps.join(", "), 80)
        );
    }
    for w in val_warnings.iter().chain(drift.security_warnings.iter()) {
        println!("  {} {w}", palette.bold_yellow("Warning:"));
    }
}

// ============================================================================
// 17. `doctor`
// ============================================================================

#[derive(Serialize)]
struct DoctorReport {
    host: HostProfile,
    dnf5_health: String,
    dnf5_locks: Vec<boreal_backends::LockHolder>,
    gpg_fedora_keys: usize,
    gpg_local_keys: usize,
    needs_restarting: Option<boreal_backends::NeedsRestartingStatus>,
    offline_pending: Option<bool>,
    coexistence: CoexistenceStatus,
    orphaned_var_app_count: usize,
    orphaned_var_app_bytes: u64,
    duplicate_runtimes_count: usize,
    duplicate_runtimes_wasted_bytes: u64,
    fwupd_device_count: Option<usize>,
    fwupd_battery_gate: Option<boreal_backends::FirmwareBatteryGate>,
    fuse_runtime: boreal_backends::FuseRuntimeSupport,
    catalog: Option<CatalogStats>,
}

async fn cmd_doctor(cli: &Cli, paths: &BorealPaths, palette: &Palette) -> Result<BorealExitCode> {
    let host = HostProbe::detect().await;
    let dnf = Dnf5Backend::new();
    let fp = FlatpakBackend::new();
    let fw = FwupdBackend::new();
    let coex = CoexistenceManager::new().inspect();

    let dnf5_locks = dnf.check_locks();
    let gpg = Dnf5Backend::scan_gpg_keyrings();
    let needs_restarting = dnf.needs_restarting().await.ok();
    let offline_pending = dnf.offline_status().await.ok().map(|s| s.pending);
    let dnf5_health = if host.has_dnf5daemon {
        format!("{:?}", dnf.health())
    } else {
        "Unavailable (org.rpm.dnf.v0 not installed)".to_string()
    };

    let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
    let orphaned_bytes: u64 = orphans.iter().map(|o| o.bytes).sum();
    let dup = fp.calculate_cross_scope_runtime_cost().unwrap_or(
        boreal_backends::CrossScopeRuntimeReport {
            duplicates: Vec::new(),
            total_wasted_bytes: 0,
        },
    );

    let fw_devices = fw.list_devices().await.ok().map(|v| v.len());
    let fw_battery = fw.battery_gate().await.ok();
    let fuse_runtime = LocalAppImageBackend::probe_fuse_runtime();
    let catalog = CatalogDb::open_current(paths)
        .ok()
        .and_then(|db| db.catalog_stats().ok());

    let report = DoctorReport {
        host: host.clone(),
        dnf5_health: dnf5_health.clone(),
        dnf5_locks: dnf5_locks.clone(),
        gpg_fedora_keys: gpg.fedora_keys.len(),
        gpg_local_keys: gpg.local_keys.len(),
        needs_restarting: needs_restarting.clone(),
        offline_pending,
        coexistence: coex.clone(),
        orphaned_var_app_count: orphans.len(),
        orphaned_var_app_bytes: orphaned_bytes,
        duplicate_runtimes_count: dup.duplicates.len(),
        duplicate_runtimes_wasted_bytes: dup.total_wasted_bytes,
        fwupd_device_count: fw_devices,
        fwupd_battery_gate: fw_battery.clone(),
        fuse_runtime,
        catalog: catalog.clone(),
    };

    if emit_if_structured(&report, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!("{}", palette.bold_cyan("BOREAL SYSTEM HEALTH DOCTOR"));
    println!();

    let host_mode_label = match host.mode {
        HostMode::Unsupported => "Unsupported (non-Fedora host)".to_string(),
        mode => format!("{mode:?}"),
    };
    let host_line = format!(
        "{} {} ({}) · {} · {} ({})",
        host.os_name,
        host.version_id,
        host.arch,
        host_mode_label,
        host.desktop,
        if host.is_wayland {
            "Wayland"
        } else {
            "X11/Headless"
        }
    );
    let host_status = if host.mode == HostMode::Unsupported {
        "WARN"
    } else {
        "OK"
    };
    print_check(palette, host_status, "Host Mode", &host_line);
    if host.mode == HostMode::Unsupported {
        print_check(
            palette,
            "WARN",
            "Non-Fedora Host",
            "RPM/dnf5, SELinux and Atomic features are unavailable on this host; Flatpak, fwupd firmware updates, AppImage and Homebrew still work.",
        );
    }

    let snap_line = match &host.snapshot_support {
        SystemSnapshotSupport::UnsafeSplitBoot {
            root_fstype,
            boot_fstype,
            ..
        } => format!(
            "Split-/boot detected (/ = {root_fstype}, /boot = {boot_fstype}) — OS rollback safely disabled; Flatpak CoW snapshots enabled"
        ),
        SystemSnapshotSupport::NativeAtomicDeployments => {
            "Native Atomic OSTree/bootc deployments active".to_string()
        }
        SystemSnapshotSupport::VerifiedUnifiedBtrfs {
            snapper_config,
            has_grub_btrfs,
        } => format!("Unified Btrfs Snapper ({snapper_config}), grub-btrfs={has_grub_btrfs}"),
        SystemSnapshotSupport::UnsupportedFilesystem { root_fstype } => {
            format!("Root filesystem: {root_fstype} (OS snapshots unavailable)")
        }
    };
    print_check(palette, "INFO", "Snapshots / Btrfs", &snap_line);

    let dnf_status = if host.has_dnf5daemon && dnf5_locks.is_empty() {
        "OK"
    } else {
        "WARN"
    };
    print_check(
        palette,
        dnf_status,
        "dnf5daemon",
        &format!(
            "available={}, health={}, active_locks={}",
            host.has_dnf5daemon,
            dnf5_health,
            dnf5_locks.len()
        ),
    );

    let gpg_status = if gpg.fedora_keys.is_empty() {
        "WARN"
    } else {
        "OK"
    };
    print_check(
        palette,
        gpg_status,
        "Fedora GPG Keys",
        &format!(
            "{} keys in /usr/share/pki/rpm-gpg, {} in /etc/pki/rpm-gpg",
            gpg.fedora_keys.len(),
            gpg.local_keys.len()
        ),
    );

    let nr_text = match (&needs_restarting, offline_pending) {
        (Some(nr), off) => format!(
            "reboot_required={} (exit {}), {} pending service(s), staged_offline={:?}",
            nr.reboot_required,
            nr.exit_code,
            nr.services.len(),
            off
        ),
        (None, off) => format!("unavailable, staged_offline={off:?}"),
    };
    let nr_level = if needs_restarting.as_ref().is_some_and(|n| n.reboot_required)
        || offline_pending == Some(true)
    {
        "WARN"
    } else {
        "OK"
    };
    print_check(palette, nr_level, "needs-restarting", &nr_text);

    let su_level = if coex.packagekit_collision_risk {
        "WARN"
    } else {
        "OK"
    };
    print_check(
        palette,
        su_level,
        "/system-update",
        &format!(
            "{:?} (PackageKit collision risk: {})",
            coex.system_update_symlink, coex.packagekit_collision_risk
        ),
    );

    let orph_level = if orphans.is_empty() { "OK" } else { "WARN" };
    print_check(
        palette,
        orph_level,
        "Orphaned ~/.var/app",
        &format!(
            "{} directory(ies) using {}",
            orphans.len(),
            format_bytes(orphaned_bytes)
        ),
    );

    let dup_level = if dup.duplicates.is_empty() {
        "OK"
    } else {
        "WARN"
    };
    print_check(
        palette,
        dup_level,
        "Cross-Scope Runtimes",
        &format!(
            "{} duplicate(s) wasting {}",
            dup.duplicates.len(),
            format_bytes(dup.total_wasted_bytes)
        ),
    );

    let fw_text = match (&fw_devices, &fw_battery) {
        (Some(cnt), Some(gate)) => format!(
            "{cnt} device(s) · battery={} (sentinel={}) · allowed={} · tpm2_luks={}",
            gate.battery_level, gate.is_desktop_ac_sentinel, gate.allowed, gate.tpm2_luks_detected
        ),
        (Some(cnt), None) => format!("{cnt} device(s)"),
        _ => "fwupd unavailable".to_string(),
    };
    print_check(
        palette,
        if host.has_fwupd { "OK" } else { "INFO" },
        "fwupd Firmware",
        &fw_text,
    );

    print_check(
        palette,
        "INFO",
        "Coexistence",
        &format!(
            "GNOME Software(installed={}, masked={}, search_off={}) · KDE Discover(installed={}, hidden={}, krunner_off={})",
            coex.gnome_software_unit_installed,
            coex.gnome_software_user_masked,
            coex.gnome_search_provider_disabled,
            coex.kde_discover_notifier_installed,
            coex.kde_discover_notifier_hidden,
            coex.kde_krunner_appstream_disabled
        ),
    );

    print_check(
        palette,
        if fuse_runtime.has_fuse2 || fuse_runtime.has_fuse3 {
            "OK"
        } else {
            "INFO"
        },
        "AppImage FUSE",
        &format!(
            "libfuse2={}, libfuse3={}, fusermount={}, fusermount3={}",
            fuse_runtime.has_fuse2,
            fuse_runtime.has_fuse3,
            fuse_runtime.has_fusermount,
            fuse_runtime.has_fusermount3
        ),
    );

    match &catalog {
        Some(stats) => print_check(
            palette,
            "OK",
            "Boreal Catalog",
            &format!(
                "gen={:?} · {} apps · {} packages · {} binaries · {} installed · {} updates",
                stats.generation,
                stats.apps_count,
                stats.packages_count,
                stats.binaries_count,
                stats.installed_apps_count,
                stats.updatable_apps_count
            ),
        ),
        None => print_check(
            palette,
            "WARN",
            "Boreal Catalog",
            "Not synced yet — run `boreal sync --local-only` to populate local index",
        ),
    }

    Ok(BorealExitCode::Success)
}

fn print_check(palette: &Palette, level: &str, label: &str, detail: &str) {
    let badge = match level {
        "OK" => palette.bold_green("[ OK ]"),
        "WARN" => palette.bold_yellow("[WARN]"),
        "ERR" => palette.bold_red("[ERR ]"),
        _ => palette.cyan("[INFO]"),
    };
    println!("{badge} {:<22} {detail}", palette.bold(label));
}

// ============================================================================
// 18. `status` (including `--waybar-json`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaybarStatusPayload {
    pub text: String,
    pub tooltip: String,
    pub class: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreStatusReport {
    pub host_mode: HostMode,
    pub os_name: String,
    pub version_id: String,
    pub catalog_synced: bool,
    pub apps_count: u64,
    pub installed_apps_count: u64,
    pub updatable_apps_count: u64,
    pub security_updates_count: u64,
    pub reboot_required: bool,
    pub staged_offline: bool,
    pub active_transactions: usize,
}

/// Pure Waybar JSON formatter (`{"text","tooltip","class"}`).
pub fn format_waybar_payload(status: &StoreStatusReport) -> WaybarStatusPayload {
    let (text, class) = if status.security_updates_count > 0 {
        (
            format!(
                "󰏗 {}!",
                status
                    .updatable_apps_count
                    .max(status.security_updates_count)
            ),
            "security-update".to_string(),
        )
    } else if status.reboot_required || status.staged_offline {
        ("󰜉 reboot".to_string(), "reboot-required".to_string())
    } else if status.updatable_apps_count > 0 {
        (
            format!("󰏗 {}", status.updatable_apps_count),
            "updates-available".to_string(),
        )
    } else {
        ("󰏗 0".to_string(), "up-to-date".to_string())
    };

    let tooltip = format!(
        "Boreal ({} {})\nApps indexed: {}\nInstalled: {}\nUpdates: {} (security: {})\nReboot required: {}\nActive tx: {}",
        status.os_name,
        status.version_id,
        status.apps_count,
        status.installed_apps_count,
        status.updatable_apps_count,
        status.security_updates_count,
        status.reboot_required || status.staged_offline,
        status.active_transactions,
    );

    WaybarStatusPayload {
        text,
        tooltip,
        class,
    }
}

async fn cmd_status(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &StatusArgs,
) -> Result<BorealExitCode> {
    let host = HostProbe::detect().await;
    let stats = CatalogDb::open_current(paths)
        .ok()
        .and_then(|db| db.catalog_stats().ok());
    let dnf = Dnf5Backend::new();
    let staged_offline = dnf
        .offline_status()
        .await
        .map(|s| s.pending)
        .unwrap_or(false);
    let reboot_required = staged_offline
        || dnf
            .needs_restarting()
            .await
            .map(|n| n.reboot_required)
            .unwrap_or(false);
    let active_transactions = StateDb::open(paths)
        .ok()
        .and_then(|s| s.list_active_transactions().ok())
        .map(|v| v.len())
        .unwrap_or(0);

    let report = StoreStatusReport {
        host_mode: host.mode,
        os_name: host.os_name,
        version_id: host.version_id,
        catalog_synced: stats.is_some(),
        apps_count: stats.as_ref().map(|s| s.apps_count).unwrap_or(0),
        installed_apps_count: stats.as_ref().map(|s| s.installed_apps_count).unwrap_or(0),
        updatable_apps_count: stats.as_ref().map(|s| s.updatable_apps_count).unwrap_or(0),
        security_updates_count: stats
            .as_ref()
            .map(|s| s.security_updates_count)
            .unwrap_or(0),
        reboot_required,
        staged_offline,
        active_transactions,
    };

    if args.waybar_json {
        let payload = format_waybar_payload(&report);
        println!("{}", serde_json::to_string(&payload)?);
        return Ok(BorealExitCode::Success);
    }

    if emit_if_structured(&report, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{} {} {} ({:?})",
        palette.bold_cyan("Boreal:"),
        report.os_name,
        report.version_id,
        report.host_mode
    );
    println!(
        "  Catalog: {} ({} apps, {} installed)  │  Updates: {} (security: {})",
        if report.catalog_synced {
            palette.green("synced")
        } else {
            palette.yellow("unsynced")
        },
        report.apps_count,
        report.installed_apps_count,
        report.updatable_apps_count,
        report.security_updates_count
    );
    println!(
        "  Reboot required: {}  │  Staged offline: {}  │  Active queue: {}",
        yes_no(report.reboot_required, palette),
        yes_no(report.staged_offline, palette),
        report.active_transactions
    );
    Ok(BorealExitCode::Success)
}

// ============================================================================
// 19. `coexistence`
// ============================================================================

struct StateDbBackupStore<'a>(&'a StateDb);

impl CoexistenceBackupStore for StateDbBackupStore<'_> {
    fn get_backup(&self, key: &str) -> Result<Option<CoexistenceBackupEntry>> {
        Ok(self
            .0
            .get_coexistence_backup(key)?
            .map(|b| CoexistenceBackupEntry {
                key: b.key,
                orig_value: b.orig_value,
                saved_at: b.saved_at,
            }))
    }

    fn set_backup(&mut self, key: &str, orig_value: &str) -> Result<()> {
        let now = jiff::Timestamp::now().as_second();
        self.0.save_coexistence_backup(key, orig_value, now)?;
        Ok(())
    }

    fn delete_backup(&mut self, key: &str) -> Result<()> {
        self.0.remove_coexistence_backup(key)?;
        Ok(())
    }
}

async fn cmd_coexistence(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &CoexistenceArgs,
) -> Result<BorealExitCode> {
    let mgr = CoexistenceManager::new();

    match &args.action {
        CoexistenceAction::Status => {
            let st = mgr.inspect();
            if emit_if_structured(&st, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!("{}", palette.bold_cyan("DESKTOP STORE COEXISTENCE STATUS"));
            println!(
                "  /system-update:   {:?} (PackageKit collision risk: {})",
                st.system_update_symlink,
                yes_no(st.packagekit_collision_risk, palette)
            );
            println!(
                "  GNOME Software:   installed={}  user_masked={}  search_disabled={}",
                yes_no(st.gnome_software_unit_installed, palette),
                yes_no(st.gnome_software_user_masked, palette),
                yes_no(st.gnome_search_provider_disabled, palette)
            );
            println!(
                "  KDE Discover:     installed={}  notifier_hidden={}  krunner_disabled={}",
                yes_no(st.kde_discover_notifier_installed, palette),
                yes_no(st.kde_discover_notifier_hidden, palette),
                yes_no(st.kde_krunner_appstream_disabled, palette)
            );
            Ok(BorealExitCode::Success)
        }
        CoexistenceAction::Enable { desktop } => {
            let (do_gnome, do_kde) = resolve_desktop_targets(*desktop, &mgr.inspect()).await;
            if cli.dry_run {
                if emit_if_structured(
                    &serde_json::json!({ "action": "enable", "gnome": do_gnome, "kde": do_kde, "dry_run": true }),
                    cli.json,
                    cli.yaml,
                )? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would enable reversible user-scoped coexistence (gnome={do_gnome}, kde={do_kde})",
                    palette.bold_cyan("DRY-RUN:")
                );
                return Ok(BorealExitCode::Success);
            }
            let state = StateDb::open(paths)?;
            let mut store = StateDbBackupStore(&state);
            if do_gnome {
                mgr.handoff_gnome(&mut store)?;
            }
            if do_kde {
                mgr.handoff_kde(&mut store)?;
            }
            let st = mgr.inspect();
            if emit_if_structured(&st, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Enabled user-scoped coexistence handoff (gnome={do_gnome}, kde={do_kde}). Use `boreal coexistence restore` anytime to undo.",
                palette.bold_green("OK:")
            );
            Ok(BorealExitCode::Success)
        }
        CoexistenceAction::Restore { desktop } => {
            let (do_gnome, do_kde) = resolve_desktop_targets(*desktop, &mgr.inspect()).await;
            if cli.dry_run {
                if emit_if_structured(
                    &serde_json::json!({ "action": "restore", "gnome": do_gnome, "kde": do_kde, "dry_run": true }),
                    cli.json,
                    cli.yaml,
                )? {
                    return Ok(BorealExitCode::Success);
                }
                println!(
                    "{} Would restore desktop store settings (gnome={do_gnome}, kde={do_kde})",
                    palette.bold_cyan("DRY-RUN:")
                );
                return Ok(BorealExitCode::Success);
            }
            let state = StateDb::open(paths)?;
            let mut store = StateDbBackupStore(&state);
            if do_gnome {
                mgr.restore_gnome(&mut store)?;
            }
            if do_kde {
                mgr.restore_kde(&mut store)?;
            }
            let st = mgr.inspect();
            if emit_if_structured(&st, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!(
                "{} Restored desktop store settings (gnome={do_gnome}, kde={do_kde}).",
                palette.bold_green("OK:")
            );
            Ok(BorealExitCode::Success)
        }
    }
}

async fn resolve_desktop_targets(
    target: DesktopTarget,
    status: &CoexistenceStatus,
) -> (bool, bool) {
    match target {
        DesktopTarget::Gnome => (true, false),
        DesktopTarget::Kde => (false, true),
        DesktopTarget::All => (true, true),
        DesktopTarget::Auto => {
            let host = HostProbe::detect().await;
            let desk = host.desktop.to_ascii_lowercase();
            let gnome = desk.contains("gnome")
                || status.gnome_software_unit_installed
                || status.gnome_software_user_masked;
            let kde = desk.contains("kde")
                || desk.contains("plasma")
                || status.kde_discover_notifier_installed
                || status.kde_discover_notifier_hidden;
            (gnome, kde)
        }
    }
}

// ============================================================================
// 20. `sync`
// ============================================================================

async fn cmd_sync(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &SyncArgs,
) -> Result<BorealExitCode> {
    if cli.dry_run {
        let sources = boreal_appstream::discover_all_catalogs(false);
        if emit_if_structured(
            &serde_json::json!({ "dry_run": true, "discovered_sources": sources.len(), "sources": sources }),
            cli.json,
            cli.yaml,
        )? {
            return Ok(BorealExitCode::Success);
        }
        println!(
            "{} Discovered {} AppStream catalog source(s) (dry-run; catalog not rebuilt).",
            palette.bold_cyan("DRY-RUN:"),
            sources.len()
        );
        for s in &sources {
            println!("  • {:<28} {}", s.source_id, s.xml_path.display());
        }
        return Ok(BorealExitCode::Success);
    }

    let report = run_sync(
        paths,
        &SyncOptions {
            force: args.force,
            local_only: args.local_only,
            skip_rpm: args.skip_rpm,
            data_dir: args.data_dir.clone(),
            root_override: cli.root.clone(),
        },
    )
    .await?;

    if emit_if_structured(&report, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{} Synced catalog generation g{} in {} ms ({})",
        palette.bold_green("SYNC COMPLETE:"),
        report.generation,
        report.duration_ms,
        report.engine
    );
    println!(
        "  Sources: {}  │  Apps: {}  │  Packages: {}  │  Binaries: {}  │  Flatpaks installed: {}",
        report.sources_discovered,
        report.apps_written,
        report.packages_written,
        report.binaries_written,
        report.installed_flatpaks
    );
    for w in &report.warnings {
        println!("  {} {w}", palette.yellow("Note:"));
    }
    Ok(BorealExitCode::Success)
}

// ============================================================================
// Small Helpers
// ============================================================================

fn yes_no(b: bool, palette: &Palette) -> String {
    if b {
        palette.green("yes")
    } else {
        palette.dim("no")
    }
}

pub fn dir_bytes(root: &Path) -> u64 {
    if !root.exists() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if let Ok(m) = std::fs::symlink_metadata(&p) {
                if m.is_dir() {
                    stack.push(p);
                } else if m.is_file() {
                    total = total.saturating_add(m.len());
                }
            }
        }
    }
    total
}

// ============================================================================
// Legal, Licence & Privacy Commands (offline, zero daemon / zero GTK)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
struct LegalDocumentOutput {
    document: String,
    title: String,
    summary: String,
    version: String,
    last_updated: String,
    source_path: String,
    body: String,
}

#[derive(Debug, Clone, Serialize)]
struct LegalOverviewOutput {
    document: String,
    version: String,
    last_updated: String,
    body: String,
    documents: Vec<LegalDocumentSummary>,
}

#[derive(Debug, Clone, Serialize)]
struct LegalDocumentSummary {
    id: String,
    title: String,
    summary: String,
    version: String,
    last_updated: String,
    source_path: String,
}

fn legal_document_output(doc: &boreal_core::legal::LegalDocument) -> LegalDocumentOutput {
    LegalDocumentOutput {
        document: doc.id.to_string(),
        title: doc.title.to_string(),
        summary: doc.summary.to_string(),
        version: doc.version.to_string(),
        last_updated: doc.last_updated.to_string(),
        source_path: doc.source_path.to_string(),
        body: boreal_core::legal::document_text(doc),
    }
}

fn cmd_legal(cli: &Cli, palette: &Palette, args: &LegalArgs) -> Result<BorealExitCode> {
    use boreal_core::legal::{
        LEGAL_DOCUMENT_VERSION, LEGAL_DOCUMENTS, LEGAL_LAST_UPDATED, legal_document,
        overview_markdown,
    };

    if args.list {
        let docs: Vec<LegalDocumentSummary> = LEGAL_DOCUMENTS
            .iter()
            .map(|d| LegalDocumentSummary {
                id: d.id.to_string(),
                title: d.title.to_string(),
                summary: d.summary.to_string(),
                version: d.version.to_string(),
                last_updated: d.last_updated.to_string(),
                source_path: d.source_path.to_string(),
            })
            .collect();
        if emit_if_structured(&docs, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        println!("{}", palette.bold_cyan("BOREAL LEGAL & PRIVACY DOCUMENTS"));
        println!(
            "Document version {} · last updated {}",
            LEGAL_DOCUMENT_VERSION, LEGAL_LAST_UPDATED
        );
        println!();
        for doc in LEGAL_DOCUMENTS {
            println!(
                "  {:<12} {} ({}) — {}",
                doc.id, doc.title, doc.source_path, doc.summary
            );
        }
        println!();
        println!(
            "Use `boreal legal <topic>` to read a document, or `boreal legal` for the overview."
        );
        return Ok(BorealExitCode::Success);
    }

    let topic = args
        .topic
        .as_deref()
        .map(|t| t.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if topic.is_empty() || topic == "overview" {
        let overview = overview_markdown();
        let payload = LegalOverviewOutput {
            document: "overview".to_string(),
            version: LEGAL_DOCUMENT_VERSION.to_string(),
            last_updated: LEGAL_LAST_UPDATED.to_string(),
            body: overview.clone(),
            documents: LEGAL_DOCUMENTS
                .iter()
                .map(|d| LegalDocumentSummary {
                    id: d.id.to_string(),
                    title: d.title.to_string(),
                    summary: d.summary.to_string(),
                    version: d.version.to_string(),
                    last_updated: d.last_updated.to_string(),
                    source_path: d.source_path.to_string(),
                })
                .collect(),
        };
        if emit_if_structured(&payload, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        print!("{overview}");
        return Ok(BorealExitCode::Success);
    }

    let Some(doc) = legal_document(&topic) else {
        eprintln!(
            "error: unknown legal topic '{topic}'. Available topics: overview, privacy, terms, license, disclaimer, trademarks, security. Use `boreal legal --list`."
        );
        return Ok(BorealExitCode::Usage);
    };
    let payload = legal_document_output(doc);
    if emit_if_structured(&payload, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    print!("{}", payload.body);
    if !payload.body.ends_with('\n') {
        println!();
    }
    Ok(BorealExitCode::Success)
}

fn cmd_license(cli: &Cli, palette: &Palette) -> Result<BorealExitCode> {
    use boreal_core::legal::DOC_LICENSE;
    let payload = legal_document_output(&DOC_LICENSE);
    if emit_if_structured(&payload, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }
    println!(
        "{}",
        palette.bold_cyan("Boreal — GNU General Public License v3.0 or later")
    );
    println!(
        "Document version {} · last updated {}",
        payload.version, payload.last_updated
    );
    println!();
    print!("{}", payload.body);
    if !payload.body.ends_with('\n') {
        println!();
    }
    Ok(BorealExitCode::Success)
}

fn cmd_licenses(cli: &Cli, palette: &Palette, args: &LicensesArgs) -> Result<BorealExitCode> {
    use boreal_core::third_party::{
        filter_packages, license_texts_for, third_party_license_data, unique_license_expressions,
    };

    if let Some(kind) = args.kind.as_deref() {
        let k = kind.to_ascii_lowercase();
        if !matches!(k.as_str(), "direct" | "transitive" | "system" | "all") {
            eprintln!(
                "error: unknown --kind '{kind}' (expected direct, transitive, system, or all)"
            );
            return Ok(BorealExitCode::Usage);
        }
    }

    let data = third_party_license_data();
    let query = args.search.as_deref().unwrap_or("");

    if let Some(show) = args.show.as_deref() {
        let needle = show.trim();
        let mut matches: Vec<&boreal_core::third_party::ThirdPartyPackage> = data
            .packages
            .iter()
            .filter(|p| p.name.eq_ignore_ascii_case(needle))
            .collect();
        if matches.is_empty() {
            matches = filter_packages(data, needle, args.license.as_deref(), args.kind.as_deref());
        }
        if matches.is_empty() {
            eprintln!("error: no bundled third-party licence entry matches '{needle}'");
            return Ok(BorealExitCode::Error);
        }
        let detailed: Vec<serde_json::Value> = matches
            .iter()
            .map(|pkg| {
                let texts: Vec<&'static str> = license_texts_for(pkg);
                serde_json::json!({
                    "name": pkg.name,
                    "version": pkg.version,
                    "license": pkg.license,
                    "dependency_kind": pkg.dependency_kind,
                    "bundled": pkg.bundled,
                    "upstream_url": pkg.upstream_url,
                    "source_url": pkg.source_url,
                    "source_availability": pkg.source_availability,
                    "copyright_notices": pkg.copyright_notices,
                    "notes": pkg.notes,
                    "license_texts": texts,
                })
            })
            .collect();
        if emit_if_structured(&detailed, cli.json, cli.yaml)? {
            return Ok(BorealExitCode::Success);
        }
        for (idx, pkg) in matches.iter().enumerate() {
            if idx > 0 {
                println!(
                    "\n{}",
                    palette.dim("────────────────────────────────────────")
                );
            }
            println!(
                "{}",
                palette.bold_cyan(&format!("{} {}", pkg.name, pkg.version))
            );
            println!("Licence:    {}", pkg.license);
            println!(
                "Kind:       {} ({})",
                pkg.dependency_kind,
                if pkg.bundled {
                    "bundled in Boreal"
                } else {
                    "system library, not bundled"
                }
            );
            if let Some(url) = pkg.upstream_url.as_deref() {
                println!("Upstream:   {url}");
            }
            if let Some(url) = pkg.source_url.as_deref() {
                println!("Source:     {url}");
            }
            if !pkg.source_availability.is_empty() {
                println!("Source availability: {}", pkg.source_availability);
            }
            if !pkg.copyright_notices.is_empty() {
                println!("Copyright:  {}", pkg.copyright_notices.join("; "));
            }
            if !pkg.notes.is_empty() {
                println!("Notes:      {}", pkg.notes);
            }
            let texts = license_texts_for(pkg);
            if texts.is_empty() {
                println!(
                    "\n(No licence text file was bundled with this entry; see THIRD-PARTY-NOTICES.md.)"
                );
            } else {
                for text in texts {
                    println!("\n{}", palette.bold("Licence text:"));
                    println!("{text}");
                }
            }
        }
        return Ok(BorealExitCode::Success);
    }

    let hits = filter_packages(data, query, args.license.as_deref(), args.kind.as_deref());
    let payload = serde_json::json!({
        "document_version": data.document_version,
        "last_updated": data.last_updated,
        "generated_from": data.generated_from,
        "total_packages": data.packages.len(),
        "returned_packages": hits.len(),
        "filters": {
            "search": args.search,
            "license": args.license,
            "kind": args.kind,
        },
        "license_expressions": unique_license_expressions(data),
        "packages": hits.iter().map(|p| serde_json::json!({
            "name": p.name,
            "version": p.version,
            "license": p.license,
            "dependency_kind": p.dependency_kind,
            "bundled": p.bundled,
            "upstream_url": p.upstream_url,
            "source_url": p.source_url,
            "source_availability": p.source_availability,
            "copyright_notices": p.copyright_notices,
            "notes": p.notes,
            "license_text_ids": p.license_text_ids,
        })).collect::<Vec<_>>(),
    });
    if emit_if_structured(&payload, cli.json, cli.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    println!(
        "{}",
        palette.bold_cyan("BOREAL THIRD-PARTY LICENCES (offline)")
    );
    println!(
        "Dataset version {} · last updated {} · {} of {} packages · generated from {}",
        data.document_version,
        data.last_updated,
        hits.len(),
        data.packages.len(),
        data.generated_from
    );
    println!();
    let headers = [
        "PACKAGE",
        "VERSION",
        "SPDX LICENCE",
        "KIND",
        "BUNDLED",
        "UPSTREAM",
    ];
    let rows: Vec<Vec<String>> = hits
        .iter()
        .map(|p| {
            vec![
                p.name.clone(),
                p.version.clone(),
                p.license.clone(),
                p.dependency_kind.clone(),
                if p.bundled {
                    "yes".to_string()
                } else {
                    "no".to_string()
                },
                p.upstream_url.clone().unwrap_or_else(|| "-".to_string()),
            ]
        })
        .collect();
    print!("{}", render_table(&headers, &rows, palette));
    println!();
    println!(
        "Use `boreal licenses --show <name>` for licence text and attribution, or `boreal licenses --json` for machine-readable output."
    );
    Ok(BorealExitCode::Success)
}

#[derive(Debug, Clone, Serialize)]
struct PrivacyStatusOutput {
    telemetry: &'static str,
    analytics: &'static str,
    advertising: &'static str,
    tracking: &'static str,
    crash_reporting: &'static str,
    accounts_required: bool,
    licence_acceptance_required: bool,
    diagnostics_uploaded: bool,
    diagnostics_sanitised_by_default: bool,
    policy_version: &'static str,
    policy_last_updated: &'static str,
    data_flow_audit: &'static str,
    local_data: boreal_core::data_management::LocalDataUsage,
    locations: Vec<boreal_core::data_management::DataLocation>,
    external_connections: Vec<&'static str>,
}

fn cmd_privacy(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &PrivacyArgs,
) -> Result<BorealExitCode> {
    use boreal_core::data_management::{data_locations, inspect_local_data};
    use boreal_core::legal::{
        DOC_PRIVACY, LEGAL_DOCUMENT_VERSION, LEGAL_LAST_UPDATED, document_text,
    };

    match args.action {
        None => {
            let payload = legal_document_output(&DOC_PRIVACY);
            if emit_if_structured(&payload, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            print!("{}", document_text(&DOC_PRIVACY));
            if !payload.body.ends_with('\n') {
                println!();
            }
            Ok(BorealExitCode::Success)
        }
        Some(PrivacyAction::Status) => {
            let usage = inspect_local_data(paths);
            let locations = data_locations(paths);
            let report = PrivacyStatusOutput {
                telemetry: "none",
                analytics: "none",
                advertising: "none",
                tracking: "none",
                crash_reporting: "none",
                accounts_required: false,
                licence_acceptance_required: false,
                diagnostics_uploaded: false,
                diagnostics_sanitised_by_default: true,
                policy_version: LEGAL_DOCUMENT_VERSION,
                policy_last_updated: LEGAL_LAST_UPDATED,
                data_flow_audit: "docs/DATA-FLOW-AUDIT.md",
                local_data: usage.clone(),
                locations: locations.clone(),
                external_connections: vec![
                    "Catalogue sync through system package managers / Flathub remote (only when you run sync or enable auto-sync)",
                    "Remote app media (icons/screenshots) downloaded on demand and cached locally",
                    "Vendor download servers when you start a vendor download",
                    "External websites opened from detail links in your browser",
                ],
            };
            if emit_if_structured(&report, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!("{}", palette.bold_cyan("BOREAL PRIVACY STATUS"));
            println!();
            println!("Telemetry / analytics / advertising / tracking: none");
            println!("Crash reporting: none · diagnostics uploaded: no (sanitised by default)");
            println!("Accounts required: no · licence acceptance required: no");
            println!(
                "Privacy Policy version {} · last updated {} · audit: docs/DATA-FLOW-AUDIT.md",
                LEGAL_DOCUMENT_VERSION, LEGAL_LAST_UPDATED
            );
            println!();
            println!("{}", palette.bold("Local Boreal-managed data"));
            println!("  Total:             {}", format_bytes(usage.total_bytes));
            println!(
                "  Catalogue DB:      {}",
                format_bytes(usage.catalog_db_bytes)
            );
            println!(
                "  Media cache:       {}",
                format_bytes(usage.media_cache_bytes)
            );
            println!(
                "  Download cache:    {}",
                format_bytes(usage.downloads_bytes)
            );
            println!(
                "  Snapshots:         {}",
                format_bytes(usage.snapshots_bytes)
            );
            println!(
                "  State database:    {}",
                format_bytes(usage.state_db_bytes)
            );
            println!("  Config:            {}", format_bytes(usage.config_bytes));
            println!(
                "  Diagnostic logs:   {} (Boreal writes diagnostics to stderr, not log files)",
                format_bytes(usage.diagnostic_logs_bytes)
            );
            println!();
            println!("{}", palette.bold("Locations"));
            for loc in &locations {
                println!("  {:<28} {}", loc.label, loc.path.display());
            }
            println!();
            println!(
                "{}",
                palette.bold("External connections (user-initiated or feature-specific)")
            );
            for line in &report.external_connections {
                println!("  • {line}");
            }
            println!();
            println!(
                "Clear eligible local caches with `boreal clean --cache`; see `boreal legal privacy` for full details."
            );
            Ok(BorealExitCode::Success)
        }
    }
}

// ============================================================================
// GitHub Repository Sources (offline config, zero daemon / zero GTK)
// ============================================================================

fn github_error_exit(err: &boreal_core::github_sources::GitHubRepoError) -> BorealExitCode {
    use boreal_core::github_sources::GitHubRepoError;
    match err {
        GitHubRepoError::InvalidFormat
        | GitHubRepoError::InvalidOwner(_)
        | GitHubRepoError::InvalidRepo(_)
        | GitHubRepoError::AlreadyAdded(_) => BorealExitCode::Usage,
        GitHubRepoError::NotFound(_) | GitHubRepoError::Io(_) | GitHubRepoError::Json(_) => {
            BorealExitCode::Error
        }
    }
}

fn cmd_github(
    cli: &Cli,
    paths: &BorealPaths,
    palette: &Palette,
    args: &GithubArgs,
) -> Result<BorealExitCode> {
    use boreal_core::github_sources::{
        GitHubRepoError, GitHubRepoSource, GitHubRepoStore, now_unix, parse_github_repo_input,
    };

    let mut store = GitHubRepoStore::load_for_paths(paths);
    match &args.action {
        GithubAction::List => {
            let repos: Vec<GitHubRepoSource> = store.list().into_iter().cloned().collect();
            if emit_if_structured(&repos, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            println!("{}", palette.bold_cyan("BOREAL GITHUB REPOSITORY SOURCES"));
            println!(
                "{} configured · store: {}",
                repos.len(),
                GitHubRepoStore::store_path(paths).display()
            );
            if repos.is_empty() {
                println!();
                println!(
                    "No GitHub repository sources configured. Add one with `boreal github add owner/repo`."
                );
                return Ok(BorealExitCode::Success);
            }
            println!();
            let headers = ["REPOSITORY", "URL", "STATUS", "ID"];
            let rows: Vec<Vec<String>> = repos
                .iter()
                .map(|r| {
                    vec![
                        r.full_name.clone(),
                        r.url.clone(),
                        if r.enabled {
                            "enabled".to_string()
                        } else {
                            "disabled".to_string()
                        },
                        r.id.clone(),
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows, palette));
            Ok(BorealExitCode::Success)
        }
        GithubAction::Add { repo } => {
            let result = if cli.dry_run {
                parse_github_repo_input(repo, true, now_unix()).and_then(|source| {
                    if store.find(&source.full_name).is_some() {
                        Err(GitHubRepoError::AlreadyAdded(source.full_name))
                    } else {
                        Ok(source)
                    }
                })
            } else {
                store.add_input(repo, now_unix())
            };
            let source = match result {
                Ok(source) => source,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Ok(github_error_exit(&err));
                }
            };
            if !cli.dry_run
                && let Err(err) = store.save_for_paths(paths)
            {
                eprintln!("error: {err}");
                return Ok(github_error_exit(&err));
            }
            let payload = serde_json::json!({
                "dry_run": cli.dry_run,
                "action": "add",
                "repository": source,
                "repositories": store.list(),
            });
            if emit_if_structured(&payload, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            if cli.dry_run {
                println!(
                    "Would add GitHub repository source {} ({})",
                    source.full_name, source.url
                );
            } else {
                println!(
                    "{} GitHub repository source {} ({})",
                    palette.bold_green("Added"),
                    source.full_name,
                    source.url
                );
            }
            Ok(BorealExitCode::Success)
        }
        GithubAction::Remove { repo } => {
            let removed = if cli.dry_run {
                match store.find(repo) {
                    Some(found) => Ok(found.clone()),
                    None => Err(GitHubRepoError::NotFound(repo.trim().to_string())),
                }
            } else {
                store.remove_input(repo)
            };
            let removed = match removed {
                Ok(source) => source,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Ok(github_error_exit(&err));
                }
            };
            if !cli.dry_run
                && let Err(err) = store.save_for_paths(paths)
            {
                eprintln!("error: {err}");
                return Ok(github_error_exit(&err));
            }
            let payload = serde_json::json!({
                "dry_run": cli.dry_run,
                "action": "remove",
                "repository": removed,
                "repositories": store.list(),
            });
            if emit_if_structured(&payload, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            if cli.dry_run {
                println!(
                    "Would remove GitHub repository source {}",
                    removed.full_name
                );
            } else {
                println!(
                    "{} GitHub repository source {}",
                    palette.bold_green("Removed"),
                    removed.full_name
                );
            }
            Ok(BorealExitCode::Success)
        }
        GithubAction::Enable { repo } | GithubAction::Disable { repo } => {
            let enabled = matches!(args.action, GithubAction::Enable { .. });
            let updated = if cli.dry_run {
                match store.find(repo) {
                    Some(found) => Ok(found.clone()),
                    None => Err(GitHubRepoError::NotFound(repo.trim().to_string())),
                }
            } else {
                store.set_enabled_input(repo, enabled)
            };
            let updated = match updated {
                Ok(source) => source,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Ok(github_error_exit(&err));
                }
            };
            if !cli.dry_run
                && let Err(err) = store.save_for_paths(paths)
            {
                eprintln!("error: {err}");
                return Ok(github_error_exit(&err));
            }
            let payload = serde_json::json!({
                "dry_run": cli.dry_run,
                "action": if enabled { "enable" } else { "disable" },
                "repository": updated,
                "repositories": store.list(),
            });
            if emit_if_structured(&payload, cli.json, cli.yaml)? {
                return Ok(BorealExitCode::Success);
            }
            if cli.dry_run {
                println!(
                    "Would {} GitHub repository source {}",
                    if enabled { "enable" } else { "disable" },
                    updated.full_name
                );
            } else {
                println!(
                    "{} GitHub repository source {}",
                    palette.bold_green(if enabled { "Enabled" } else { "Disabled" }),
                    updated.full_name
                );
            }
            Ok(BorealExitCode::Success)
        }
    }
}

/// Decode `source_mask` bitfield cleanly for TUI badges.
#[allow(dead_code)]
pub fn has_flatpak_source(mask: i64) -> bool {
    (mask
        & (source_bits::FLATPAK_FLATHUB
            | source_bits::FLATPAK_FEDORA_OCI
            | source_bits::FLATPAK_OTHER))
        != 0
}
