// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Unified App Detail Page + Source Comparison Switcher + 5-Tab Installed App Lifecycle Cockpit:
//! - Jrixalo Design System v2.0.1 ("Frosted Espresso") styling, 4px spacing grid, responsive layout
//! - Hero header with async icon, version, source badge, `[Compare N Sources ⇄]` dialog + 6-phase Migration
//! - Interactive 4-Pillar Trust & Fit Strip (Provenance, Capability Nutrition, Anti-Features, Desktop Fit)
//! - 5-Tab Lifecycle Cockpit (100% non-blocking async I/O off the GTK main thread):
//!   1. Overview
//!   2. Permissions (Live Flatseal parity via `FlatpakBackend::set_user_override` + Reset to Defaults)
//!   3. Storage & Data (Live Warehouse parity: proportional footprint bar, CoW snapshots, Restore, Zap dialog)
//!   4. Versions & Rollback (EVR/commit, Pin/Unpin + Flatpak mask, commit log + Rollback & Pin auto-mask)
//!   5. Add-ons & Plugins.

use crate::state::{
    AppContext, confinement_badge, format_bytes, format_timestamp_short, load_cli_overlay,
    primary_source_badge, trust_tier_badge, wayland_badge,
};
use crate::views::fixit::{FixItCallbacks, FixItScenario, open_fixit_dialog};
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::{
    apply_safe_ellipsize, build_app_icon_tile, build_pill, confirm_open_external_url,
    contextual_notice_alert, jx_alert, jx_empty_state, jx_section_overline, jx_stat_card,
    plain_action_row, plain_alert_dialog, plain_expander_row, plain_pref_group, plain_switch_row,
    plain_toast, present_jx_dialog, row_icon, switch_row_icon,
};
use boreal_backends::{
    AppImageBackend, DevToolsBackend, EffectivePermissions, FlatpakBackend, InstalledFlatpakRef,
    LocalAppImageBackend, PermissionOverrideDiff, SnapshotStorageMode,
};
use boreal_core::notices::ContextualNoticeKind;
use boreal_core::{
    AntiFeatureInput, AppKind, AppRecord, AutoMaskRecord, BinaryRecord, BorealPaths, CatalogDb,
    CliOverlayEntry, ConfinementTier, InstallScope, PackageRecord, PermissionEntry,
    ProvenanceInput, SearchEngine, SearchFilters, SourceKind, StateDb, TrustAssessment, TrustInput,
    TrustTier, UserPinRecord, WaylandFitInput, assess_trust, classify_confinement,
    classify_provenance,
};
use boreal_media::{GpuRenderDecision, probe_system_drm_cards};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

/// Maximum directory traversal depth when estimating `~/.var/app/<id>` footprint.
const MAX_DIR_SCAN_DEPTH: usize = 16;
/// Maximum filesystem entries scanned so massive data trees never stall background workers.
const MAX_DIR_SCAN_ENTRIES: usize = 8_000;

/// Strip leading redundant `"0:"` RPM epoch from user-facing version strings.
fn clean_display_version(ver: &str) -> &str {
    ver.strip_prefix("0:").unwrap_or(ver)
}

/// Push or focus a Unified App Detail + 5-Tab Lifecycle Cockpit page on `ctx.nav_view`.
///
/// Deduplicates by `detail:<canonical_id>` tag (never triggers `Duplicate page tag` criticals)
/// and performs all SQLite, Flatpak, and filesystem inspection asynchronously off the GTK thread.
pub fn open_app_detail(ctx: &Rc<AppContext>, canonical_id: &str) {
    if let Some(vendor) = crate::views::vendor_apps::find_vendor_app(ctx, canonical_id) {
        crate::views::vendor_apps::open_vendor_dialog(ctx, vendor);
        return;
    }
    let tag = format!("detail:{canonical_id}");
    let initial_title = quick_initial_title(ctx, canonical_id);

    let page_root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let clamp = adw::Clamp::builder()
        .maximum_size(1240)
        .child(&page_root)
        .build();

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();

    let nav_page = if let Some(existing) = ctx.nav_view.find_page(&tag) {
        existing.set_title(&initial_title);
        existing.set_child(Some(&scrolled));
        if ctx.nav_view.visible_page().as_ref() != Some(&existing) {
            ctx.nav_view.pop_to_page(&existing);
        }
        existing
    } else {
        let page = adw::NavigationPage::builder()
            .title(&initial_title)
            .tag(&tag)
            .child(&scrolled)
            .build();
        ctx.nav_view.push(&page);
        page
    };

    let active_tab = Rc::new(RefCell::new("overview".to_string()));
    let load_gen = Rc::new(Cell::new(0u64));

    render_detail_loading(&page_root, &initial_title);
    reload_detail_async(
        ctx,
        &page_root,
        &nav_page,
        canonical_id,
        &active_tab,
        &load_gen,
    );

    // Register weak-guarded post-transaction and catalog-reload hooks so installing, removing,
    // migrating, or syncing refreshes the active detail view in-place automatically.
    let register_refresh = |is_tx_hook: bool| {
        let ctx_weak = Rc::downgrade(ctx);
        let root_weak = page_root.downgrade();
        let page_weak = nav_page.downgrade();
        let cid = canonical_id.to_string();
        let tab_rc = Rc::clone(&active_tab);
        let gen_rc = Rc::clone(&load_gen);
        let expected_tag = tag.clone();

        let cb = move || {
            let (Some(ctx), Some(root), Some(page)) =
                (ctx_weak.upgrade(), root_weak.upgrade(), page_weak.upgrade())
            else {
                return;
            };
            if ctx.nav_view.find_page(&expected_tag).as_ref() != Some(&page) {
                return;
            }
            reload_detail_async(&ctx, &root, &page, &cid, &tab_rc, &gen_rc);
        };

        if is_tx_hook {
            ctx.register_tx_hook_keyed("detail", cb);
        } else {
            ctx.register_reload_hook_keyed("detail", cb);
        }
    };
    register_refresh(true);
    register_refresh(false);
}

fn quick_initial_title(ctx: &Rc<AppContext>, canonical_id: &str) -> String {
    if let Some(card) = ctx
        .home_cards
        .borrow()
        .iter()
        .find(|c| c.canonical_id == canonical_id)
    {
        return card.display_name.clone();
    }
    let stripped = canonical_id.strip_prefix("cli:").unwrap_or(canonical_id);
    stripped
        .rsplit('.')
        .next()
        .unwrap_or(stripped)
        .replace('_', " ")
}

fn render_detail_loading(container: &gtk4::Box, display_name: &str) {
    clear_box(container);

    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(16)
        .halign(gtk4::Align::Fill)
        .css_classes(["jx-panel"])
        .build();

    let spinner = gtk4::Spinner::builder()
        .spinning(true)
        .width_request(24)
        .height_request(24)
        .valign(gtk4::Align::Center)
        .build();
    card.append(&spinner);

    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    col.append(&jx_section_overline("LOADING APP DETAILS"));
    col.append(
        &gtk4::Label::builder()
            .label(format!("Inspecting {display_name}…"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["title-3"])
            .build(),
    );
    col.append(
        &gtk4::Label::builder()
            .label("Loading catalog metadata, live Flatpak status, and trust assessment.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["jx-editorial"])
            .build(),
    );
    card.append(&col);
    container.append(&card);
}

fn reload_detail_async(
    ctx: &Rc<AppContext>,
    page_root: &gtk4::Box,
    nav_page: &adw::NavigationPage,
    canonical_id: &str,
    active_tab: &Rc<RefCell<String>>,
    load_gen: &Rc<Cell<u64>>,
) {
    let my_gen = load_gen.get().wrapping_add(1);
    load_gen.set(my_gen);

    let paths = ctx.paths.clone();
    let gpu_decision = ctx.gpu_decision.clone();
    let cid = canonical_id.to_string();

    let ctx_weak = Rc::downgrade(ctx);
    let root_weak = page_root.downgrade();
    let page_weak = nav_page.downgrade();
    let tab_rc = Rc::clone(active_tab);
    let gen_rc = Rc::clone(load_gen);

    ctx.spawn_bg(
        async move {
            tokio::task::spawn_blocking(move || load_detail_bundle_bg(&paths, &gpu_decision, &cid))
                .await
                .ok()
        },
        move |loaded_opt| {
            if gen_rc.get() != my_gen {
                return;
            }
            let (Some(ctx), Some(root), Some(page), Some(loaded)) = (
                ctx_weak.upgrade(),
                root_weak.upgrade(),
                page_weak.upgrade(),
                loaded_opt,
            ) else {
                return;
            };

            page.set_title(&loaded.app.display_name);
            clear_box(&root);
            populate_detail_content(&ctx, &root, loaded, &tab_rc);
        },
    );
}

struct DetailBundle {
    app: AppRecord,
    packages: Vec<PackageRecord>,
    binaries: Vec<BinaryRecord>,
    static_perms: Vec<PermissionEntry>,
    portal_perms: Vec<PermissionEntry>,
    effective_perms: Option<EffectivePermissions>,
    runtime_bytes: u64,
    assessment: TrustAssessment,
    primary_pkg: Option<PackageRecord>,
    is_installed: bool,
    has_hybrid_dgpu: bool,
    cli_overlay_match: Option<CliOverlayEntry>,
    config_dir: PathBuf,
}

fn resolve_catalog_app(db: &CatalogDb, raw_id: &str) -> Option<AppRecord> {
    if let Ok(Some(app)) = db.get_app_by_canonical_id(raw_id) {
        return Some(app);
    }
    let stripped = raw_id
        .strip_prefix("cli:")
        .or_else(|| raw_id.strip_prefix("rpm:"))
        .unwrap_or(raw_id);
    if stripped != raw_id
        && let Ok(Some(app)) = db.get_app_by_canonical_id(stripped)
    {
        return Some(app);
    }
    for candidate in [format!("cli:{stripped}"), format!("rpm:{stripped}")] {
        if candidate != raw_id
            && let Ok(Some(app)) = db.get_app_by_canonical_id(&candidate)
        {
            return Some(app);
        }
    }
    None
}

/// Query live `rpm -q` for one package name on the local system (runs in ~3-5 ms off-thread),
/// returning `(evr, arch, install_bytes)` when installed.
fn probe_live_installed_rpm(pkg_name: &str) -> Option<(String, String, i64)> {
    let trimmed = pkg_name.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains(':') {
        return None;
    }
    let out = std::process::Command::new("rpm")
        .args(["-q", "--qf", "%{EVR}\t%{ARCH}\t%{SIZE}\n", "--", trimmed])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let first_line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let mut cols = first_line.split('\t');
    let evr = cols.next()?.trim().to_string();
    let arch = cols
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(std::env::consts::ARCH)
        .to_string();
    let size = cols
        .next()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    Some((evr, arch, size))
}

fn load_detail_bundle_bg(
    paths: &BorealPaths,
    gpu_decision: &GpuRenderDecision,
    canonical_id: &str,
) -> DetailBundle {
    let mut app_opt: Option<AppRecord> = None;
    let mut packages = Vec::new();
    let mut binaries = Vec::new();
    let mut permissions = Vec::new();
    let mut anti_features = Vec::new();

    if let Ok(db) = CatalogDb::open_current(paths)
        && let Some(app) = resolve_catalog_app(&db, canonical_id)
    {
        packages = db.get_packages_for_app(app.app_id).unwrap_or_default();
        binaries = db.get_binaries_for_app(app.app_id).unwrap_or_default();
        permissions = db.get_permissions_for_app(app.app_id).unwrap_or_default();
        anti_features = db.get_anti_features_for_app(app.app_id).unwrap_or_default();
        app_opt = Some(app);
    }

    // Live Flatpak disk check (runs off-thread) so installed Flatpaks reflect real-time state
    // immediately after install/uninstall even before `boreal-sync` rebuilds catalog.current.
    let fp_backend = FlatpakBackend::new();
    let all_refs_opt = fp_backend.list_installed_refs(true).ok();
    let mut live_fp: Option<InstalledFlatpakRef> = None;
    let mut runtime_bytes: u64 = 0;

    if let Some(ref all_refs) = all_refs_opt {
        let installed_app_ids: HashSet<String> = all_refs
            .iter()
            .filter(|r| !r.is_runtime)
            .map(|r| r.app_id.clone())
            .collect();

        // Reconcile stale catalog Flatpak `is_installed` flags against live disk state.
        for pkg in &mut packages {
            if pkg.source_kind == SourceKind::Flatpak {
                let actually_installed = installed_app_ids.contains(&pkg.pkg_name);
                pkg.is_installed = actually_installed;
            }
        }

        live_fp = all_refs
            .iter()
            .filter(|r| !r.is_runtime)
            .find(|r| {
                r.app_id == canonical_id
                    || packages
                        .iter()
                        .any(|p| p.source_kind == SourceKind::Flatpak && p.pkg_name == r.app_id)
            })
            .cloned();

        if let Some(ref fp) = live_fp {
            if let Some(existing) = packages.iter_mut().find(|p| {
                p.source_kind == SourceKind::Flatpak
                    && p.pkg_name == fp.app_id
                    && (p.origin.eq_ignore_ascii_case(&fp.origin) || p.origin.is_empty())
            }) {
                existing.is_installed = true;
                existing.scope = fp.scope;
                existing.branch = fp.branch.clone();
                existing.installed_evr = Some(fp.commit.chars().take(12).collect());
                if fp.install_bytes > 0 {
                    existing.install_bytes = fp.install_bytes as i64;
                }
                if existing.flatpak_runtime.is_none() {
                    existing.flatpak_runtime = fp.runtime.clone();
                }
                if existing.flatpak_eol.is_none() {
                    existing.flatpak_eol = fp.eol.clone();
                }
            } else {
                packages.insert(
                    0,
                    PackageRecord {
                        package_id: 0,
                        app_id: app_opt.as_ref().map(|a| a.app_id).unwrap_or(0),
                        source_kind: SourceKind::Flatpak,
                        origin: fp.origin.clone(),
                        pkg_name: fp.app_id.clone(),
                        pkg_name_norm: fp.app_id.to_ascii_lowercase(),
                        arch: fp.arch.clone(),
                        scope: fp.scope,
                        branch: fp.branch.clone(),
                        ref_string: format!("app/{}/{}/{}", fp.app_id, fp.arch, fp.branch),
                        is_installed: true,
                        installed_evr: Some(fp.commit.chars().take(12).collect()),
                        available_evr: None,
                        has_update: false,
                        install_reason: "user".to_string(),
                        download_bytes: fp.install_bytes as i64,
                        install_bytes: fp.install_bytes as i64,
                        license_spdx: None,
                        summary: String::new(),
                        homepage_url: None,
                        source_rpm: None,
                        comps_group: None,
                        flatpak_runtime: fp.runtime.clone(),
                        flatpak_eol: fp.eol.clone(),
                        build_time: 0,
                        install_time: 0,
                        provenance_json: None,
                    },
                );
            }

            if let Some(ref rt) = fp.runtime {
                let rt_id = rt.split('/').next().unwrap_or(rt);
                if let Some(rt_ref) = all_refs.iter().find(|r| {
                    r.is_runtime
                        && (format!("{}/{}/{}", r.app_id, r.arch, r.branch) == *rt
                            || r.app_id == rt_id)
                }) {
                    runtime_bytes = rt_ref.install_bytes;
                }
            }
        }
    }

    let effective_perms = live_fp
        .as_ref()
        .and_then(|fp| fp_backend.get_effective_permissions_for_ref(fp).ok());

    if let Some(ref eff) = effective_perms
        && permissions.is_empty()
    {
        permissions = eff.entries.clone();
    }

    // Reconcile RPM `is_installed` state against live `rpm -q` so installs & removals reflect
    // immediately before `boreal-sync` rebuilds `catalog.current`.
    for pkg in &mut packages {
        if pkg.source_kind == SourceKind::Rpm {
            match probe_live_installed_rpm(&pkg.pkg_name) {
                Some((evr, arch, size)) => {
                    pkg.is_installed = true;
                    pkg.installed_evr = Some(evr);
                    if pkg.arch.is_empty() {
                        pkg.arch = arch;
                    }
                    if size > 0 {
                        pkg.install_bytes = size;
                    }
                }
                None => {
                    pkg.is_installed = false;
                }
            }
        }
    }

    let cli_overlay = load_cli_overlay();
    let mut app = app_opt
        .unwrap_or_else(|| build_fallback_app(&cli_overlay, canonical_id, live_fp.is_some()));

    let stripped_id = canonical_id
        .strip_prefix("cli:")
        .or_else(|| canonical_id.strip_prefix("rpm:"))
        .unwrap_or(canonical_id);
    let cli_overlay_match = cli_overlay.into_iter().find(|c| {
        c.rpm == app.canonical_id
            || format!("cli:{}", c.rpm) == app.canonical_id
            || c.rpm == stripped_id
            || packages.iter().any(|p| p.pkg_name == c.rpm)
    });

    // Populate synthetic live package record for managed AppImages, Homebrew/mise tools, or
    // unsynced RPM/CLI packages so Detail never falls back to a bogus Flathub install.
    if packages.is_empty() {
        if let Some(ai_id) = canonical_id.strip_prefix("appimage:") {
            let managed_path = paths.appimages_dir().join(format!("{ai_id}.json"));
            let bin_guess = paths.appimages_dir().join(format!("{ai_id}.AppImage"));
            let exists = managed_path.is_file() || bin_guess.is_file();
            app.display_name = ai_id.to_string();
            app.summary = "Managed local AppImage package".to_string();
            packages.push(PackageRecord {
                package_id: 0,
                app_id: app.app_id,
                source_kind: SourceKind::AppImage,
                origin: "local".to_string(),
                pkg_name: ai_id.to_string(),
                pkg_name_norm: ai_id.to_ascii_lowercase(),
                arch: std::env::consts::ARCH.to_string(),
                scope: InstallScope::User,
                branch: String::new(),
                ref_string: bin_guess.display().to_string(),
                is_installed: exists,
                installed_evr: Some("local".to_string()),
                available_evr: None,
                has_update: false,
                install_reason: "user".to_string(),
                download_bytes: 0,
                install_bytes: std::fs::metadata(&bin_guess)
                    .map(|m| m.len() as i64)
                    .unwrap_or(0),
                license_spdx: None,
                summary: app.summary.clone(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: None,
                flatpak_eol: None,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            });
        } else if let Some(formula) = canonical_id
            .strip_prefix("homebrew:")
            .or_else(|| canonical_id.strip_prefix("brew:"))
        {
            app.app_kind = AppKind::CliTool;
            app.display_name = formula.to_string();
            packages.push(PackageRecord {
                package_id: 0,
                app_id: app.app_id,
                source_kind: SourceKind::Homebrew,
                origin: "homebrew".to_string(),
                pkg_name: formula.to_string(),
                pkg_name_norm: formula.to_ascii_lowercase(),
                arch: std::env::consts::ARCH.to_string(),
                scope: InstallScope::User,
                branch: String::new(),
                ref_string: formula.to_string(),
                is_installed: true,
                installed_evr: None,
                available_evr: None,
                has_update: false,
                install_reason: "user".to_string(),
                download_bytes: 0,
                install_bytes: 0,
                license_spdx: None,
                summary: app.summary.clone(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: None,
                flatpak_eol: None,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            });
        } else if canonical_id.starts_with("cli:")
            || canonical_id.starts_with("rpm:")
            || cli_overlay_match.is_some()
            || is_cli_only(app.app_kind)
            || !looks_like_flatpak_app_id(stripped_id)
        {
            let rpm_name = cli_overlay_match
                .as_ref()
                .map(|c| c.rpm.clone())
                .unwrap_or_else(|| stripped_id.to_string());
            let live_rpm = probe_live_installed_rpm(&rpm_name);
            let rpm_installed = live_rpm.is_some();
            let (inst_evr, arch, size) = match live_rpm {
                Some((evr, a, sz)) => (Some(evr), a, sz),
                None => (None, std::env::consts::ARCH.to_string(), 0),
            };
            packages.push(PackageRecord {
                package_id: 0,
                app_id: app.app_id,
                source_kind: SourceKind::Rpm,
                origin: "fedora".to_string(),
                pkg_name: rpm_name.clone(),
                pkg_name_norm: rpm_name.to_ascii_lowercase(),
                arch,
                scope: InstallScope::System,
                branch: String::new(),
                ref_string: rpm_name,
                is_installed: rpm_installed,
                installed_evr: inst_evr,
                available_evr: None,
                has_update: false,
                install_reason: "user".to_string(),
                download_bytes: 0,
                install_bytes: size,
                license_spdx: app.license_spdx.clone(),
                summary: app.summary.clone(),
                homepage_url: app.homepage_url.clone(),
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: None,
                flatpak_eol: None,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            });
        }
    }

    let is_installed = live_fp.is_some()
        || packages.iter().any(|p| p.is_installed)
        || (packages.is_empty() && app.installed_mask != 0);

    let primary_pkg = packages
        .iter()
        .find(|p| p.is_installed)
        .or_else(|| packages.first())
        .cloned();

    let source_kind = primary_pkg
        .as_ref()
        .map(|p| p.source_kind)
        .unwrap_or(SourceKind::Flatpak);
    let origin = primary_pkg
        .as_ref()
        .map(|p| p.origin.as_str())
        .unwrap_or("flathub");

    let (portal_perms, static_perms): (Vec<PermissionEntry>, Vec<PermissionEntry>) = permissions
        .into_iter()
        .partition(|p| p.source == "portal_runtime" || p.perm_category == "portal");

    let toolkit_hint = app.categories.iter().find_map(|c| {
        if c.eq_ignore_ascii_case("GTK") {
            Some("gtk3")
        } else if c.eq_ignore_ascii_case("Qt") {
            Some("qt6")
        } else {
            None
        }
    });

    let assessment = assess_trust(&TrustInput {
        source_kind,
        app_kind: app.app_kind,
        provenance: ProvenanceInput {
            source_kind: Some(source_kind),
            origin,
            license_spdx: app.license_spdx.as_deref(),
            is_gpg_signed: true,
            signed_by_fedora_key: origin == "fedora" || origin == "updates",
            flathub_verified: app.is_verified && origin.eq_ignore_ascii_case("flathub"),
            flathub_verify_method: app.verify_method.as_deref(),
            flathub_verify_detail: app.verify_detail.as_deref(),
            has_build_log_url: app.is_verified,
            has_public_manifest: source_kind == SourceKind::Flatpak,
            has_proprietary_tag: !app.is_foss,
            ..Default::default()
        },
        static_perms: &static_perms,
        portals: &portal_perms,
        anti_features: AntiFeatureInput {
            source_kind: Some(source_kind),
            license_spdx: app.license_spdx.as_deref(),
            flatpak_eol: primary_pkg.as_ref().and_then(|p| p.flatpak_eol.as_deref()),
            has_security_update: app.has_security_update,
            has_proprietary_tag: !app.is_foss,
            overlay_anti_features: &anti_features,
            ..Default::default()
        },
        wayland: WaylandFitInput {
            app_kind: Some(app.app_kind),
            static_perms: &static_perms,
            toolkit_hint,
            ..Default::default()
        },
        has_root_install_scripts: matches!(
            source_kind,
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
        ),
    });

    let has_hybrid_dgpu = detect_hybrid_dgpu_available(gpu_decision);
    let config_dir = app_config_dir(&app.canonical_id, primary_pkg.as_ref());

    DetailBundle {
        app,
        packages,
        binaries,
        static_perms,
        portal_perms,
        effective_perms,
        runtime_bytes,
        assessment,
        primary_pkg,
        is_installed,
        has_hybrid_dgpu,
        cli_overlay_match,
        config_dir,
    }
}

fn build_fallback_app(
    cli_overlay: &[CliOverlayEntry],
    canonical_id: &str,
    installed: bool,
) -> AppRecord {
    let candidate_rpm = canonical_id
        .strip_prefix("cli:")
        .or_else(|| canonical_id.strip_prefix("rpm:"))
        .unwrap_or(canonical_id);
    if let Some(cli) = cli_overlay.iter().find(|e| e.rpm == candidate_rpm) {
        return AppRecord {
            app_id: 0,
            canonical_id: cli.rpm.clone(),
            app_kind: AppKind::CliCurated,
            display_name: cli.name.clone(),
            name_norm: cli.name.to_ascii_lowercase(),
            name_en: cli.name.clone(),
            summary: cli.summary.clone(),
            summary_en: cli.summary.clone(),
            description_md: cli
                .example
                .clone()
                .map(|ex| format!("Example usage:\n{ex}")),
            developer_name: None,
            homepage_url: cli.homepage.clone(),
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("MIT".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("fedora_koji".to_string()),
            verify_detail: Some("Fedora Official RPM".to_string()),
            source_mask: 1,
            installed_mask: i64::from(installed),
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: cli.categories.clone(),
            keywords: cli.tags.clone(),
            oars_rating_json: None,
            popularity_score: 10.0,
            desktop_id: None,
            aliases: cli.binaries.clone(),
            updated_at: 0,
        };
    }

    let nice = canonical_id
        .rsplit('.')
        .next()
        .unwrap_or(canonical_id)
        .replace('_', " ");
    AppRecord {
        app_id: 0,
        canonical_id: canonical_id.to_string(),
        app_kind: AppKind::Desktop,
        display_name: nice.clone(),
        name_norm: nice.to_ascii_lowercase(),
        name_en: nice,
        summary: "Run boreal-sync to load full Fedora & Flathub metadata.".to_string(),
        summary_en: String::new(),
        description_md: None,
        developer_name: None,
        homepage_url: None,
        vcs_url: None,
        bugtracker_url: None,
        license_spdx: None,
        is_foss: true,
        trust_tier: TrustTier::Tier3CommunityPackaged,
        is_verified: false,
        verify_method: None,
        verify_detail: None,
        source_mask: 0,
        installed_mask: i64::from(installed),
        has_update: false,
        has_security_update: false,
        icon_local_path: None,
        icon_remote_url: None,
        accent_color_hex: None,
        screenshots: Vec::new(),
        categories: Vec::new(),
        keywords: Vec::new(),
        oars_rating_json: None,
        popularity_score: 0.0,
        desktop_id: None,
        aliases: Vec::new(),
        updated_at: 0,
    }
}

fn populate_detail_content(
    ctx: &Rc<AppContext>,
    outer: &gtk4::Box,
    bundle: DetailBundle,
    active_tab: &Rc<RefCell<String>>,
) {
    let bundle = Rc::new(bundle);

    // 1. Hero Header (.jx-panel)
    outer.append(&build_hero_header(ctx, &bundle));

    // 1b. Concise contextual notice when publisher identity or package provenance
    // could not be verified from the available source metadata.
    if !bundle.app.is_verified && bundle.assessment.provenance >= TrustTier::Tier3CommunityPackaged
    {
        outer.append(&contextual_notice_alert(
            ContextualNoticeKind::UnverifiedApplication,
        ));
    }

    // 2. Interactive 4-Pillar Trust & Fit Strip (responsive FlowBox)
    outer.append(&build_four_pillar_strip(ctx, &bundle));

    // 3. 5-Tab Installed App Lifecycle Cockpit (responsive BreakpointBin + ViewSwitcher + ViewStack)
    outer.append(&build_lifecycle_cockpit(ctx, &bundle, active_tab));
}

fn build_hero_header(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let hero = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(18)
        .css_classes(["jx-panel"])
        .build();

    // Left Zone: 64x64 frameless raster icon (or soft tinted fallback avatar)
    let icon_tile = build_app_icon_tile(
        ctx,
        bundle.app.icon_local_path.clone(),
        bundle.app.canonical_id.clone(),
        bundle.primary_pkg.as_ref().map(|p| p.origin.clone()),
        bundle.app.app_kind,
        &bundle.app.categories,
        64,
    );
    icon_tile.set_valign(gtk4::Align::Center);
    hero.append(&icon_tile);

    // Center Zone: Eyebrow + Name + Summary + Clean Borderless Metadata Pills
    let meta_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let kind_overline = match bundle.app.app_kind {
        AppKind::CliCurated | AppKind::CliTool | AppKind::Console => "COMMAND-LINE TOOL",
        AppKind::Addon | AppKind::ShellExtension => "EXTENSION & ADD-ON",
        AppKind::Font => "TYPEFACE",
        AppKind::Runtime | AppKind::Library => "RUNTIME",
        _ => "APPLICATION",
    };

    let eyebrow_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    eyebrow_row.append(&jx_section_overline(kind_overline));
    if let Some(ref dev) = bundle.app.developer_name
        && !dev.trim().is_empty()
    {
        let dev_lbl = gtk4::Label::builder()
            .label(format!("· {}", dev.trim()))
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        apply_safe_ellipsize(&dev_lbl, 36);
        eyebrow_row.append(&dev_lbl);
    }
    meta_col.append(&eyebrow_row);

    let title_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let title_lbl = gtk4::Label::builder()
        .label(&bundle.app.display_name)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["title-1"])
        .build();
    title_row.append(&title_lbl);
    if bundle.app.is_verified {
        title_row.append(
            &gtk4::Image::builder()
                .icon_name("boreal-verified-symbolic")
                .pixel_size(18)
                .valign(gtk4::Align::Center)
                .tooltip_text("Verified publisher / official package")
                .css_classes(["jx-accent-fg"])
                .build(),
        );
    }
    meta_col.append(&title_row);

    if !bundle.app.summary.trim().is_empty() {
        meta_col.append(
            &gtk4::Label::builder()
                .label(&bundle.app.summary)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }

    let badges_flow = make_wrapping_flow(6, 6);
    badges_flow.set_margin_top(4);

    let origin_name = bundle
        .primary_pkg
        .as_ref()
        .map(|p| format!("{} ({})", p.origin, p.source_kind.as_str()))
        .unwrap_or_else(|| "Flathub".to_string());
    let (src_lbl, src_css) = primary_source_badge(&origin_name);
    let src_pill = build_pill(
        src_lbl,
        src_css,
        Some(&format!("Active source {origin_name}")),
    );
    src_pill.set_tooltip_text(Some(&format!("Active source: {origin_name}")));
    append_flow_item(&badges_flow, &src_pill);

    if let Some(raw_ver) = bundle
        .primary_pkg
        .as_ref()
        .and_then(|p| p.installed_evr.as_deref().or(p.available_evr.as_deref()))
    {
        let ver = clean_display_version(raw_ver);
        let pill = build_pill(ver, "pill-muted", Some(&format!("Version {ver}")));
        pill.add_css_class("jx-mono");
        append_flow_item(&badges_flow, &pill);
    }

    if bundle.is_installed {
        append_flow_item(
            &badges_flow,
            &build_pill("Installed", "pill-safe", Some("Application is installed")),
        );
    }
    if bundle.app.has_security_update {
        append_flow_item(
            &badges_flow,
            &build_pill(
                "Security Update",
                "pill-danger",
                Some("Security update available"),
            ),
        );
    } else if bundle.app.has_update {
        append_flow_item(
            &badges_flow,
            &build_pill("Update Available", "pill-warn", Some("Update available")),
        );
    }

    if let Some(ref lic) = bundle.app.license_spdx
        && !lic.trim().is_empty()
    {
        let lic_pill = build_pill(lic.trim(), "pill-muted", Some(&format!("License {lic}")));
        apply_safe_ellipsize(&lic_pill, 18);
        append_flow_item(&badges_flow, &lic_pill);
    }

    if ctx.is_power_mode() {
        let id_pill = build_pill(
            &bundle.app.canonical_id,
            "pill-muted",
            Some(&format!("Canonical ID {}", bundle.app.canonical_id)),
        );
        id_pill.add_css_class("jx-mono");
        apply_safe_ellipsize(&id_pill, 28);
        append_flow_item(&badges_flow, &id_pill);
    }

    meta_col.append(&badges_flow);
    hero.append(&meta_col);

    // Right Zone: Compact Action Cluster (Primary Launch / Install + Remove + Source Switcher)
    let action_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .halign(gtk4::Align::End)
        .valign(gtk4::Align::Center)
        .build();

    let primary_btns = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .build();

    if bundle.is_installed {
        if !is_cli_only(bundle.app.app_kind) {
            let launch_btn = gtk4::Button::builder()
                .label("Launch")
                .tooltip_text(format!("Launch {}", bundle.app.display_name))
                .css_classes(["suggested-action"])
                .build();
            launch_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Launch {}",
                bundle.app.display_name
            ))]);
            {
                let ctx = Rc::clone(ctx);
                let bundle = Rc::clone(bundle);
                launch_btn.connect_clicked(move |_| launch_app(&ctx, &bundle, false));
            }
            primary_btns.append(&launch_btn);

            if bundle.has_hybrid_dgpu {
                let dgpu_btn = gtk4::Button::builder()
                    .label("dGPU")
                    .tooltip_text(format!(
                        "Launch {} on discrete GPU via switcherooctl",
                        bundle.app.display_name
                    ))
                    .css_classes(["jx-btn-secondary"])
                    .build();
                dgpu_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "Launch {} on discrete GPU",
                    bundle.app.display_name
                ))]);
                {
                    let ctx = Rc::clone(ctx);
                    let bundle = Rc::clone(bundle);
                    dgpu_btn.connect_clicked(move |_| launch_app(&ctx, &bundle, true));
                }
                primary_btns.append(&dgpu_btn);
            }
        }

        let remove_btn = gtk4::Button::builder()
            .label("Remove…")
            .tooltip_text(format!(
                "Uninstall or clean residual data for {}",
                bundle.app.display_name
            ))
            .css_classes(["destructive-action"])
            .build();
        remove_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Remove {}",
            bundle.app.display_name
        ))]);
        {
            let ctx = Rc::clone(ctx);
            let bundle = Rc::clone(bundle);
            remove_btn.connect_clicked(move |_| open_zap_uninstall_dialog(&ctx, &bundle));
        }
        primary_btns.append(&remove_btn);
    } else {
        let install_btn = gtk4::Button::builder()
            .label("Install")
            .tooltip_text(format!(
                "Preview transaction and install {}",
                bundle.app.display_name
            ))
            .css_classes(["suggested-action"])
            .build();
        install_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Install {}",
            bundle.app.display_name
        ))]);
        {
            let ctx = Rc::clone(ctx);
            let bundle = Rc::clone(bundle);
            install_btn.connect_clicked(move |_| trigger_install_app(&ctx, &bundle));
        }
        primary_btns.append(&install_btn);
    }
    action_col.append(&primary_btns);

    let secondary_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .build();

    if !bundle.is_installed
        && let Some(ref pkg) = bundle.primary_pkg
        && pkg.download_bytes > 0
    {
        secondary_row.append(
            &gtk4::Label::builder()
                .label(format!("{} dl", format_bytes(pkg.download_bytes as u64)))
                .valign(gtk4::Align::Center)
                .css_classes(["dim-label", "caption", "jx-mono"])
                .build(),
        );
    }

    let source_count = bundle.packages.len().max(1);
    let compare_btn = gtk4::Button::builder()
        .label(format!("Compare {source_count} Sources"))
        .tooltip_text("Compare available sources, trust tiers, and migration options")
        .css_classes(["jx-btn-secondary", "caption"])
        .build();
    compare_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Compare {source_count} available sources for {}",
        bundle.app.display_name
    ))]);
    {
        let ctx = Rc::clone(ctx);
        let bundle = Rc::clone(bundle);
        compare_btn.connect_clicked(move |_| open_source_comparison_dialog(&ctx, &bundle));
    }
    secondary_row.append(&compare_btn);
    action_col.append(&secondary_row);

    hero.append(&action_col);
    hero
}

fn build_four_pillar_strip(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let section = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();

    section.append(&jx_section_overline("TRUST & COMPATIBILITY"));

    let strip = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(8)
        .css_classes(["boreal-trust-strip"])
        .build();
    strip.set_accessible_role(gtk4::AccessibleRole::Group);
    strip.update_property(&[gtk4::accessible::Property::Label(
        "Trust and Hardware Fit Summary",
    )]);

    let a = &bundle.assessment;
    let (prov_lbl, prov_css, _) = trust_tier_badge(a.provenance);
    let (conf_lbl, conf_css) = confinement_badge(a.confinement);
    let (wl_lbl, wl_css) = wayland_badge(a.wayland_fit);

    let health_lbl = if a.anti_features.is_empty() {
        if a.is_foss {
            "FOSS · Healthy".to_string()
        } else {
            "Proprietary · Healthy".to_string()
        }
    } else {
        format!(
            "{} · {} Notice(s)",
            if a.is_foss { "FOSS" } else { "Non-FOSS" },
            a.anti_features.len()
        )
    };
    let health_css = if a.anti_features.iter().any(|x| x.severity == "high") {
        "pill-danger"
    } else if !a.anti_features.is_empty() {
        "pill-warn"
    } else {
        "pill-safe"
    };

    let conf_display =
        if a.confinement == ConfinementTier::UnsandboxedHost || a.confinement_holes.is_empty() {
            conf_lbl.to_string()
        } else {
            format!("{conf_lbl} ({})", a.confinement_holes.len())
        };

    let pillars = [
        (
            "Provenance",
            "boreal-verified-symbolic",
            prov_lbl.to_string(),
            prov_css,
            0u8,
        ),
        (
            "Confinement",
            "boreal-sandbox-symbolic",
            conf_display,
            conf_css,
            1u8,
        ),
        (
            "Maintenance",
            "boreal-doctor-symbolic",
            health_lbl,
            health_css,
            2u8,
        ),
        (
            "Desktop Fit",
            "boreal-wayland-symbolic",
            wl_lbl.to_string(),
            wl_css,
            3u8,
        ),
    ];

    for (heading, icon_name, value, css, pillar_idx) in pillars {
        let inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .build();
        let heading_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        heading_row.append(
            &gtk4::Image::builder()
                .icon_name(icon_name)
                .css_classes(["dim-label"])
                .build(),
        );
        let h_lbl = gtk4::Label::builder()
            .label(heading)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        apply_safe_ellipsize(&h_lbl, 14);
        heading_row.append(&h_lbl);
        inner.append(&heading_row);
        let pill = build_pill(&value, css, None);
        pill.set_halign(gtk4::Align::Start);
        apply_safe_ellipsize(&pill, 16);
        inner.append(&pill);

        let btn = gtk4::Button::builder()
            .child(&inner)
            .hexpand(true)
            .width_request(116)
            .tooltip_text(format!("{heading}: {value} — click for full breakdown"))
            .css_classes(["boreal-trust-pill", "flat"])
            .build();
        btn.set_accessible_role(gtk4::AccessibleRole::Button);
        btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "{heading}: {value}. Click for full breakdown."
        ))]);

        let ctx_c = Rc::clone(ctx);
        let bundle_c = Rc::clone(bundle);
        btn.connect_clicked(move |_| open_trust_pillar_dialog(&ctx_c, &bundle_c, pillar_idx));
        append_flow_item(&strip, &btn);
    }

    section.append(&strip);
    section
}

fn open_trust_pillar_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>, pillar_idx: u8) {
    let a = &bundle.assessment;
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();

    let title = match pillar_idx {
        0 => "Source & Build Verification",
        1 => "Sandbox & Permissions",
        2 => "Maintenance & Notices",
        _ => "Display & GPU Support",
    };

    match pillar_idx {
        0 => {
            let group = plain_pref_group(a.provenance.label(), Some(&a.provenance_reason));
            let row_lic = plain_action_row(
                "SPDX License",
                Some(bundle.app.license_spdx.as_deref().unwrap_or("Not declared")),
            );
            row_lic.add_suffix(&build_pill(
                if a.is_foss {
                    "OSI/FSF FOSS"
                } else {
                    "Non-FOSS"
                },
                if a.is_foss { "pill-safe" } else { "pill-warn" },
                None,
            ));
            row_icon(&row_lic, "boreal-doc-symbolic");
            group.add(&row_lic);

            let row_scripts = plain_action_row(
                "Install-Time Privilege",
                Some(if a.has_root_install_scripts {
                    "Root RPM install scripts may execute during installation (inspectable before commit)."
                } else {
                    "User-space sandboxed package — zero root install scripts."
                }),
            );
            row_icon(&row_scripts, "boreal-key-symbolic");
            group.add(&row_scripts);
            body.append(&group);
        }
        1 => {
            let g_conf = plain_pref_group(
                a.confinement.label(),
                Some(
                    "Sandboxed Flatpak packages rank ahead of unsandboxed host packages at matching trust levels.",
                ),
            );

            if a.portals.is_empty() {
                let r = plain_action_row(
                    "No Recorded Portal Grants",
                    Some(
                        "xdg-desktop-portal capabilities prompt interactively on demand with zero standing privilege.",
                    ),
                );
                row_icon(&r, "boreal-sandbox-symbolic");
                g_conf.add(&r);
            } else {
                for p in &a.portals {
                    let r = plain_action_row(
                        &format!("Portal: {p}"),
                        Some("Prompted dynamically per action (zero standing privilege)"),
                    );
                    row_icon(&r, "boreal-sandbox-symbolic");
                    g_conf.add(&r);
                }
            }
            body.append(&g_conf);

            let g_holes = plain_pref_group("Static Sandbox Holes / Host Access", None);
            if a.confinement == ConfinementTier::Unknown {
                let r = plain_action_row(
                    "No Permission Metadata",
                    Some("Sandbox confinement could not be determined from catalog metadata."),
                );
                row_icon(&r, "boreal-warning-symbolic");
                g_holes.add(&r);
            } else if a.confinement_holes.is_empty() {
                let r = plain_action_row(
                    "No Static Sandbox Holes Detected",
                    Some("Strict portal-only confinement."),
                );
                row_icon(&r, "boreal-check-symbolic");
                g_holes.add(&r);
            } else {
                for hole in &a.confinement_holes {
                    let r = plain_action_row(hole, Some("Static standing capability"));
                    row_icon(&r, "boreal-warning-symbolic");
                    g_holes.add(&r);
                }
            }
            body.append(&g_holes);
        }
        2 => {
            let g = plain_pref_group(
                "Detected Anti-Features & Maintenance Health",
                Some(
                    "Category A checks are 100% machine-verified from SPDX, DNF5 advisories, and Flatpak EOL metadata.",
                ),
            );
            if a.anti_features.is_empty() {
                let r = plain_action_row(
                    "No Anti-Features Detected",
                    Some("Active runtime, zero known unpatched CVEs in catalog."),
                );
                row_icon(&r, "boreal-check-symbolic");
                g.add(&r);
            } else {
                for af in &a.anti_features {
                    let row = plain_action_row(&af.code, Some(&af.detail));
                    row_icon(&row, "boreal-warning-symbolic");
                    let css = match af.severity.as_str() {
                        "high" => "pill-danger",
                        "warn" => "pill-warn",
                        _ => "pill-muted",
                    };
                    row.add_suffix(&build_pill(&af.severity, css, None));
                    g.add(&row);
                }
            }
            body.append(&g);
        }
        _ => {
            let is_flatpak = bundle
                .primary_pkg
                .as_ref()
                .is_some_and(|p| p.source_kind == SourceKind::Flatpak);
            let g = plain_pref_group(
                a.wayland_fit.label(),
                Some("Local Wayland display, fractional scaling, and GPU media fit assessment."),
            );
            {
                let r = plain_action_row("Display Protocol", Some(a.wayland_fit.label()));
                row_icon(&r, "boreal-wayland-symbolic");
                g.add(&r);
            }
            {
                let r = plain_action_row(
                    "Hybrid GPU Policy",
                    Some(&format!("{:?}", ctx.gpu_decision)),
                );
                row_icon(&r, "boreal-gpu-symbolic");
                g.add(&r);
            }

            let electron_row = plain_action_row(
                "Blurry Electron / Chromium Window on Scaled Wayland?",
                Some(
                    "Apply safe ELECTRON_OZONE_PLATFORM_HINT=auto + sockets=wayland;fallback-x11; override.",
                ),
            );
            let can_fix_wayland = bundle.is_installed && is_flatpak;
            let fix_wayland_tooltip = if !bundle.is_installed {
                "Install this Flatpak first before applying Wayland scaling overrides."
            } else if !is_flatpak {
                "Flatpak Wayland override Fix-It applies to installed Flatpak apps."
            } else {
                "Open Wayland scaling Fix-It assistant"
            };
            let fix_wayland_btn = gtk4::Button::builder()
                .label("Fix-It: Wayland Scaling…")
                .valign(gtk4::Align::Center)
                .sensitive(can_fix_wayland)
                .tooltip_text(fix_wayland_tooltip)
                .build();
            fix_wayland_btn.update_property(&[gtk4::accessible::Property::Label(
                "Open Wayland scaling Fix-It dialog",
            )]);
            {
                let ctx_w = Rc::clone(ctx);
                let app_id = bundle
                    .primary_pkg
                    .as_ref()
                    .map(|p| p.pkg_name.clone())
                    .unwrap_or_else(|| bundle.app.canonical_id.clone());
                let name = bundle.app.display_name.clone();
                fix_wayland_btn.connect_clicked(move |_| {
                    open_fixit_dialog(
                        &ctx_w,
                        FixItScenario::BlurryElectronWayland {
                            app_id: app_id.clone(),
                            display_name: name.clone(),
                        },
                        FixItCallbacks::default(),
                    );
                });
            }
            row_icon(&electron_row, "boreal-fixit-symbolic");
            electron_row.add_suffix(&fix_wayland_btn);
            g.add(&electron_row);

            let codec_row = plain_action_row(
                "Fedora Media Codecs & Third-Party Repos",
                Some(
                    "Enable official Cisco OpenH264 or configure fedora-third-party repositories.",
                ),
            );
            let fix_codec_btn = gtk4::Button::builder()
                .label("Fix-It: Media Codecs…")
                .valign(gtk4::Align::Center)
                .tooltip_text("Configure Fedora OpenH264 and third-party media codecs")
                .build();
            fix_codec_btn.update_property(&[gtk4::accessible::Property::Label(
                "Open Media Codecs Fix-It dialog",
            )]);
            {
                let ctx_m = Rc::clone(ctx);
                fix_codec_btn.connect_clicked(move |_| {
                    open_fixit_dialog(
                        &ctx_m,
                        FixItScenario::MediaCodecsAndThirdParty { context_note: None },
                        FixItCallbacks::default(),
                    );
                });
            }
            row_icon(&codec_row, "boreal-media-symbolic");
            codec_row.add_suffix(&fix_codec_btn);
            g.add(&codec_row);
            body.append(&g);
        }
    }

    let _ = present_jx_dialog(ctx, title, 580, 480, &body, None::<&gtk4::Widget>);
}

fn open_source_comparison_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();

    let intro = gtk4::Label::builder()
        .label("Compare every deduplicated source side-by-side. Installed sources keep update affinity unless you explicitly migrate.")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["jx-editorial"])
        .build();
    body.append(&intro);

    let has_installed_fp = bundle
        .packages
        .iter()
        .any(|p| p.is_installed && p.source_kind == SourceKind::Flatpak);
    let has_alternate_fp = bundle.packages.iter().any(|p| {
        p.source_kind == SourceKind::Flatpak
            && !p.is_installed
            && bundle.packages.iter().any(|cur| {
                cur.is_installed && cur.source_kind == SourceKind::Flatpak && cur.origin != p.origin
            })
    });
    if has_installed_fp && has_alternate_fp {
        body.append(&contextual_notice_alert(
            ContextualNoticeKind::ApplicationMigration,
        ));
    }

    let group = plain_pref_group("Available Sources", None);
    body.append(&group);

    let (dialog, toast_overlay) = present_jx_dialog(
        ctx,
        &format!("Compare Sources — {}", bundle.app.display_name),
        680,
        520,
        &body,
        None::<&gtk4::Widget>,
    );

    let installed_fp = bundle
        .packages
        .iter()
        .find(|p| p.is_installed && p.source_kind == SourceKind::Flatpak)
        .cloned();

    if bundle.packages.is_empty() {
        let r = plain_action_row(
            "No source records indexed yet",
            Some(
                "Run boreal-sync to compare Fedora RPM, Fedora OCI Flatpak, and Flathub side-by-side.",
            ),
        );
        row_icon(&r, "boreal-info-symbolic");
        group.add(&r);
        return;
    }

    for pkg in &bundle.packages {
        let (tier, _) = classify_provenance(&ProvenanceInput {
            source_kind: Some(pkg.source_kind),
            origin: &pkg.origin,
            license_spdx: pkg
                .license_spdx
                .as_deref()
                .or(bundle.app.license_spdx.as_deref()),
            is_gpg_signed: true,
            signed_by_fedora_key: pkg.origin == "fedora" || pkg.origin == "updates",
            flathub_verified: bundle.app.is_verified && pkg.origin.eq_ignore_ascii_case("flathub"),
            has_build_log_url: bundle.app.is_verified,
            has_public_manifest: pkg.source_kind == SourceKind::Flatpak,
            has_proprietary_tag: !bundle.app.is_foss,
            ..Default::default()
        });

        let conf_label =
            honest_source_confinement_label(pkg, bundle.primary_pkg.as_ref(), &bundle.static_perms);
        let ver = clean_display_version(
            pkg.installed_evr
                .as_deref()
                .or(pkg.available_evr.as_deref())
                .unwrap_or("latest"),
        );
        let size_txt = if pkg.install_bytes > 0 {
            format_bytes(pkg.install_bytes as u64)
        } else if pkg.download_bytes > 0 {
            format!("{} dl", format_bytes(pkg.download_bytes as u64))
        } else {
            "size unknown".to_string()
        };

        let src_icon = match pkg.source_kind {
            SourceKind::Flatpak => "boreal-package-symbolic",
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => "boreal-repo-symbolic",
            SourceKind::Homebrew => "boreal-terminal-symbolic",
            _ => "boreal-package-symbolic",
        };
        let row = plain_action_row(
            &format!(
                "{} ({} · {})",
                pkg.origin,
                pkg.source_kind.as_str(),
                pkg.scope.as_str()
            ),
            Some(&format!(
                "Version: {ver} · {} · {conf_label} · {size_txt}",
                tier.label()
            )),
        );
        row_icon(&row, src_icon);

        if pkg.is_installed {
            row.add_suffix(&build_pill(
                "Installed",
                "pill-safe",
                Some("Installed source"),
            ));
        } else if pkg.source_kind == SourceKind::Flatpak
            && let Some(ref cur_fp) = installed_fp
            && cur_fp.origin != pkg.origin
        {
            let migrate_btn = gtk4::Button::builder()
                .label("⇄ Migrate Source & Keep Data")
                .valign(gtk4::Align::Center)
                .tooltip_text(format!(
                    "Migrate from {} to {} with automatic CoW data backup",
                    cur_fp.origin, pkg.origin
                ))
                .css_classes(["suggested-action"])
                .build();
            let ctx_m = Rc::clone(ctx);
            let from_pkg = cur_fp.clone();
            let to_pkg = pkg.clone();
            let dlg_weak = dialog.downgrade();
            let overlay_weak = toast_overlay.downgrade();
            migrate_btn.connect_clicked(move |btn| {
                trigger_flatpak_migration_async(
                    &ctx_m,
                    &from_pkg,
                    &to_pkg,
                    btn,
                    dlg_weak.clone(),
                    overlay_weak.clone(),
                );
            });
            row.add_suffix(&migrate_btn);
        } else {
            let use_btn = gtk4::Button::builder()
                .label("Install")
                .valign(gtk4::Align::Center)
                .tooltip_text(format!("Install from {}", pkg.origin))
                .build();
            let ctx_i = Rc::clone(ctx);
            let pkg_c = pkg.clone();
            let name = bundle.app.display_name.clone();
            let dlg_weak = dialog.downgrade();
            use_btn.connect_clicked(move |_| {
                if let Some(dlg) = dlg_weak.upgrade() {
                    dlg.close();
                }
                install_single_package(&ctx_i, &name, &pkg_c);
            });
            row.add_suffix(&use_btn);
        }
        group.add(&row);
    }
}

fn trigger_flatpak_migration_async(
    ctx: &Rc<AppContext>,
    from_pkg: &PackageRecord,
    to_pkg: &PackageRecord,
    button: &gtk4::Button,
    compare_dialog: glib::WeakRef<adw::Dialog>,
    dialog_toast_overlay: glib::WeakRef<adw::ToastOverlay>,
) {
    button.set_sensitive(false);
    let btn_weak = button.downgrade();
    let ctx_weak = Rc::downgrade(ctx);

    let from_bg = from_pkg.clone();
    let to_bg = to_pkg.clone();
    let from_ui = from_pkg.clone();
    let to_ui = to_pkg.clone();

    ctx.spawn_bg(
        async move {
            tokio::task::spawn_blocking(move || {
                let backend = FlatpakBackend::new();
                backend
                    .plan_migration(
                        &from_bg.pkg_name,
                        &from_bg.origin,
                        &to_bg.pkg_name,
                        &to_bg.origin,
                        from_bg.installed_evr.as_deref(),
                        to_bg.available_evr.as_deref(),
                        from_bg.scope,
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("Migration planner task failed: {e}"))?
        },
        move |plan_res| {
            if let Some(btn) = btn_weak.upgrade() {
                btn.set_sensitive(true);
            }
            let Some(ctx) = ctx_weak.upgrade() else {
                return;
            };

            match plan_res {
                Ok(plan) => {
                    let mut subtitle = format!(
                        "6-Phase Zero-Data-Loss Migration: {} ({}) -> {} ({}). Snapshot: {}",
                        plan.from_app_id,
                        plan.from_remote,
                        plan.to_app_id,
                        plan.to_remote,
                        plan.snapshot_dir.display(),
                    );
                    if let Some(ref risk) = plan.downgrade_risk {
                        subtitle.push_str(&format!(" — Downgrade warning: {}", risk.warning));
                    }
                    if !plan.stripped_override_keys.is_empty() {
                        subtitle.push_str(&format!(
                            " — Sanitized override keys: {}",
                            plan.stripped_override_keys.join(", ")
                        ));
                    }

                    let items = vec![TxDiffItem {
                        section: TxDiffSection::Replacing,
                        name: format!(
                            "{} ({} -> {})",
                            plan.from_app_id, plan.from_remote, plan.to_remote
                        ),
                        detail: format!(
                            "Scope: {} · CoW snapshot preserved 7 days · target ID {}",
                            plan.scope.as_str(),
                            plan.to_app_id
                        ),
                        download_bytes: to_ui.download_bytes.max(0) as u64,
                        disk_delta_bytes: to_ui.install_bytes - from_ui.install_bytes,
                    }];

                    let spec = TxPreviewSpec {
                        title: format!(
                            "Migrate {} ({} -> {})",
                            plan.from_app_id, plan.from_remote, plan.to_remote
                        ),
                        subtitle,
                        action: TxActionKind::FlatpakMigrate {
                            plan,
                            dry_run: false,
                        },
                        items,
                        total_download_bytes: to_ui.download_bytes.max(0) as u64,
                        net_disk_delta_bytes: to_ui.install_bytes - from_ui.install_bytes,
                        supports_recommends_toggle: false,
                        initial_include_recommends: true,
                        primary_button_label: "Migrate & Keep Data".to_string(),
                        destructive: false,
                    };

                    // Close the Compare Sources dialog cleanly before opening the Tx Preview dialog.
                    if let Some(dlg) = compare_dialog.upgrade() {
                        dlg.close();
                    }
                    open_tx_dialog(&ctx, spec);
                }
                Err(err) => {
                    let msg = format!("Cannot plan migration: {err}");
                    if let Some(overlay) = dialog_toast_overlay.upgrade() {
                        overlay.add_toast(plain_toast(&msg));
                    } else {
                        ctx.toast(&msg);
                    }
                }
            }
        },
    );
}

/// 5-Tab Installed App Lifecycle Cockpit (`Overview`, `Permissions`, `Storage & Data`,
/// `Versions & Rollback`, `Add-ons & Plugins`) with responsive narrow/wide tab switching.
fn build_lifecycle_cockpit(
    ctx: &Rc<AppContext>,
    bundle: &Rc<DetailBundle>,
    active_tab: &Rc<RefCell<String>>,
) -> gtk4::Box {
    let wrapper = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();

    let stack = adw::ViewStack::new();

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .halign(gtk4::Align::Fill)
        .hexpand(true)
        .build();

    // Horizontal ScrolledWindow with natural child width guarantees the 5 tabs never ellipsize
    // on desktop widths and scroll smoothly on 360px-560px narrow layouts.
    let switcher_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(false)
        .hexpand(true)
        .child(&switcher)
        .build();
    wrapper.append(&switcher_scroller);

    // Tab 1: Overview
    let overview = build_tab_overview(ctx, bundle);
    stack.add_titled_with_icon(
        &overview,
        Some("overview"),
        "Overview",
        "boreal-doc-symbolic",
    );

    // Tab 2: Sandbox & Permissions (Flatseal Parity)
    let permissions = build_tab_permissions(ctx, bundle);
    stack.add_titled_with_icon(
        &permissions,
        Some("permissions"),
        "Sandbox",
        "boreal-sandbox-symbolic",
    );

    // Tab 3: Storage (Warehouse Parity)
    let storage = build_tab_storage(ctx, bundle);
    stack.add_titled_with_icon(
        &storage,
        Some("storage"),
        "Storage",
        "boreal-storage-symbolic",
    );

    // Tab 4: Versions & Rollback
    let versions = build_tab_versions(ctx, bundle);
    stack.add_titled_with_icon(
        &versions,
        Some("versions"),
        "Versions",
        "boreal-history-symbolic",
    );

    // Tab 5: Add-ons & Plugins
    let addons = build_tab_addons(ctx, bundle);
    stack.add_titled_with_icon(&addons, Some("addons"), "Add-ons", "boreal-addon-symbolic");

    // Restore previously active sub-tab on post-transaction refreshes, and track future changes.
    let desired_tab = active_tab.borrow().clone();
    if stack.child_by_name(&desired_tab).is_some() {
        stack.set_visible_child_name(&desired_tab);
    }
    {
        let tab_rc = Rc::clone(active_tab);
        stack.connect_visible_child_name_notify(move |st| {
            if let Some(name) = st.visible_child_name() {
                *tab_rc.borrow_mut() = name.to_string();
            }
        });
    }

    wrapper.append(&stack);
    wrapper
}

fn build_tab_overview(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();

    // Critical health callouts (EOL runtime or pending security update)
    if let Some(ref pkg) = bundle.primary_pkg
        && let Some(ref eol) = pkg.flatpak_eol
    {
        col.append(&jx_alert(
            "danger",
            "boreal-danger-symbolic",
            "End-of-Life Flatpak Runtime",
            Some(&format!(
                "This package's runtime is marked end-of-life ({eol}). Security updates may no longer be delivered."
            )),
        ));
    }

    if bundle.app.has_security_update {
        col.append(&jx_alert(
            "danger",
            "boreal-warning-symbolic",
            "Security Update Pending",
            Some("An advisory-backed security update is available in the Updates view."),
        ));
    }

    // Desktop Integration (hybrid dGPU launch & user config folder — primary Launch lives in the hero)
    if bundle.is_installed {
        let actions_group = plain_pref_group("Desktop Integration", None);

        if !is_cli_only(bundle.app.app_kind) && bundle.has_hybrid_dgpu {
            let row_dgpu = plain_action_row(
                "Launch on Discrete GPU",
                Some("Offload rendering onto your discrete GPU via switcherooctl"),
            );
            row_icon(&row_dgpu, "boreal-gpu-symbolic");
            let btn_dgpu = gtk4::Button::builder()
                .label("Launch on dGPU")
                .valign(gtk4::Align::Center)
                .tooltip_text("Launch on discrete GPU using switcherooctl")
                .css_classes(["jx-btn-secondary"])
                .build();
            btn_dgpu.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Launch {} on discrete GPU",
                bundle.app.display_name
            ))]);
            {
                let ctx = Rc::clone(ctx);
                let b = Rc::clone(bundle);
                btn_dgpu.connect_clicked(move |_| launch_app(&ctx, &b, true));
            }
            row_dgpu.add_suffix(&btn_dgpu);
            actions_group.add(&row_dgpu);
        }

        let cfg_dir = bundle.config_dir.clone();
        let cfg_display = display_config_dir(&cfg_dir);
        let row_cfg = plain_action_row("Configuration & Data Folder", Some(&cfg_display));
        row_icon(&row_cfg, "boreal-folder-symbolic");
        let btn_open_cfg = gtk4::Button::builder()
            .label("Open Folder")
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Open {cfg_display} in your file manager"))
            .build();
        btn_open_cfg.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open configuration folder {cfg_display}"
        ))]);
        {
            let ctx = Rc::clone(ctx);
            let path = cfg_dir;
            btn_open_cfg.connect_clicked(move |_| open_config_dir_async(&ctx, path.clone()));
        }
        row_cfg.add_suffix(&btn_open_cfg);
        actions_group.add(&row_cfg);
        col.append(&actions_group);
    }

    // About Description & Runtime Metadata
    let desc_section = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    desc_section.append(&jx_section_overline("ABOUT"));

    let desc = bundle
        .app
        .description_md
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&bundle.app.summary);
    let desc_lbl = gtk4::Label::builder()
        .label(desc)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["jx-editorial"])
        .build();
    let desc_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    desc_card.append(&desc_lbl);
    desc_section.append(&desc_card);
    col.append(&desc_section);

    let meta_group = plain_pref_group("Runtime & Links", None);
    let mut has_meta_rows = false;

    if let Some(ref pkg) = bundle.primary_pkg
        && let Some(ref rt) = pkg.flatpak_runtime
    {
        let row_rt = plain_action_row("Flatpak Runtime", Some(rt));
        row_icon(&row_rt, "boreal-package-symbolic");
        if let Some(ref eol) = pkg.flatpak_eol {
            row_rt.add_suffix(&build_pill(&format!("EOL: {eol}"), "pill-danger", None));
        } else {
            row_rt.add_suffix(&build_pill("Supported", "pill-safe", None));
        }
        meta_group.add(&row_rt);
        has_meta_rows = true;
    }

    if let Some(ref url) = bundle.app.homepage_url
        && !url.trim().is_empty()
    {
        let trimmed = url.trim();
        let row_home = plain_action_row("Homepage", Some(trimmed));
        row_icon(&row_home, "boreal-globe-symbolic");
        if is_safe_web_url(trimmed) {
            row_home.set_activatable(true);
            row_home.set_tooltip_text(Some(&format!("Open {trimmed} in browser")));
            row_home.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Open homepage {trimmed}"
            ))]);

            let open_btn = gtk4::Button::builder()
                .icon_name("boreal-external-symbolic")
                .valign(gtk4::Align::Center)
                .tooltip_text(format!("Open {trimmed} in default browser"))
                .css_classes(["flat"])
                .build();
            open_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Open homepage for {} in browser",
                bundle.app.display_name
            ))]);

            {
                let ctx_u = Rc::clone(ctx);
                let url_s = trimmed.to_string();
                open_btn.connect_clicked(move |_| launch_safe_url(&ctx_u, &url_s));
            }
            {
                let ctx_u = Rc::clone(ctx);
                let url_s = trimmed.to_string();
                row_home.connect_activated(move |_| launch_safe_url(&ctx_u, &url_s));
            }
            row_home.add_suffix(&open_btn);
        }
        meta_group.add(&row_home);
        has_meta_rows = true;
    }

    if has_meta_rows {
        col.append(&meta_group);
    }

    // CLI Binaries & Command Examples
    if !bundle.binaries.is_empty() || bundle.cli_overlay_match.is_some() {
        let cli_group = plain_pref_group("Command-Line Binaries & Examples", None);
        for bin in bundle.binaries.iter().take(12) {
            let row = plain_action_row(&bin.bin_name, Some(&bin.full_path));
            row_icon(&row, "boreal-terminal-symbolic");
            let copy_bin_btn = gtk4::Button::builder()
                .icon_name("boreal-copy-symbolic")
                .valign(gtk4::Align::Center)
                .tooltip_text(format!("Copy '{}' to clipboard", bin.bin_name))
                .css_classes(["flat"])
                .build();
            copy_bin_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Copy binary name {}",
                bin.bin_name
            ))]);
            let bin_name = bin.bin_name.clone();
            let ctx_b = Rc::clone(ctx);
            copy_bin_btn.connect_clicked(move |btn| {
                btn.clipboard().set_text(&bin_name);
                ctx_b.toast(&format!("Copied '{bin_name}' to clipboard"));
            });
            row.add_suffix(&copy_bin_btn);
            cli_group.add(&row);
        }
        if let Some(ref entry) = bundle.cli_overlay_match
            && let Some(ref ex) = entry.example
        {
            let ex_row = plain_action_row("Example Command", Some(ex));
            row_icon(&ex_row, "boreal-terminal-symbolic");
            let copy_btn = gtk4::Button::builder()
                .label("Copy")
                .valign(gtk4::Align::Center)
                .tooltip_text("Copy example command to clipboard")
                .build();
            copy_btn.update_property(&[gtk4::accessible::Property::Label(
                "Copy example command to clipboard",
            )]);
            let cmd = ex.clone();
            let ctx_c = Rc::clone(ctx);
            copy_btn.connect_clicked(move |btn| {
                btn.clipboard().set_text(&cmd);
                ctx_c.toast("Copied command to clipboard");
            });
            ex_row.add_suffix(&copy_btn);
            cli_group.add(&ex_row);
        }
        col.append(&cli_group);
    }

    col
}

/// Tab 2: Live Flatseal-Parity Permissions Editor (100% async override writes + revert-on-error).
fn build_tab_permissions(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();

    let is_flatpak = bundle
        .primary_pkg
        .as_ref()
        .is_some_and(|p| p.source_kind == SourceKind::Flatpak);

    if !is_flatpak {
        col.append(&jx_alert(
            "warning",
            "boreal-warning-symbolic",
            "Unsandboxed Host Package",
            Some("This package runs directly on the host without a Flatpak bubblewrap sandbox. Use Compare Sources to install a verified Flathub build when available."),
        ));
        let host_group = plain_pref_group(
            "Host Execution Model",
            Some("Direct access to your user session without Flatpak per-app overrides."),
        );
        let row = plain_action_row(
            "Full User-Space Host Access",
            Some("Direct access to your home directory, network, session D-Bus, and host devices."),
        );
        row.add_suffix(&build_pill("Unsandboxed Host", "pill-warn", None));
        host_group.add(&row);
        col.append(&host_group);
        return col;
    }

    if bundle.assessment.confinement == ConfinementTier::EscapeCapableSandbox {
        col.append(&jx_alert(
            "danger",
            "boreal-warning-symbolic",
            "Sandbox Escape Capability Detected",
            Some("This Flatpak currently holds high-privilege host filesystem or D-Bus access that can escape confinement."),
        ));
    }

    // Section A: Real Dynamic Portals from `bundle.portal_perms` / effective session bus
    let portals_group = plain_pref_group(
        "Dynamic Portals (Zero Standing Privilege)",
        Some("Recorded xdg-desktop-portal permissions granted dynamically on demand."),
    );

    let mut portal_items: Vec<(String, String, String)> = Vec::new();
    let mut seen_portals: HashSet<String> = HashSet::new();

    for p in &bundle.portal_perms {
        if seen_portals.insert(p.perm_target.clone()) {
            let mode = if p.access_mode.is_empty() {
                "ask"
            } else {
                p.access_mode.as_str()
            };
            portal_items.push((
                format_portal_display_name(&p.perm_target),
                format!(
                    "Target: {} · Mode: {} · Source: {}",
                    p.perm_target, mode, p.source
                ),
                mode.to_string(),
            ));
        }
    }
    if let Some(ref eff) = bundle.effective_perms {
        for (bus, policy) in &eff.effective.session_bus {
            if bus.starts_with("org.freedesktop.portal.") && seen_portals.insert(bus.clone()) {
                portal_items.push((
                    format_portal_display_name(bus),
                    format!("Session Bus: {bus} · Policy: {policy}"),
                    policy.clone(),
                ));
            }
        }
    }

    if portal_items.is_empty() {
        col.append(&jx_alert(
            "info",
            "boreal-sandbox-symbolic",
            "No Persisted Portal Grants Recorded",
            Some("No xdg-desktop-portal permissions are currently recorded for this app. File Chooser, Camera, Screen Cast, and Notifications prompt interactively when requested."),
        ));
    } else {
        for (title, sub, mode) in portal_items {
            let row = plain_action_row(&title, Some(&sub));
            row_icon(&row, "boreal-sandbox-symbolic");
            let (pill_txt, pill_css) =
                if mode.eq_ignore_ascii_case("deny") || mode.eq_ignore_ascii_case("none") {
                    ("Denied", "pill-muted")
                } else {
                    ("Portal", "pill-safe")
                };
            row.add_suffix(&build_pill(pill_txt, pill_css, None));
            portals_group.add(&row);
        }
        col.append(&portals_group);
    }

    // Section B: Static Sandbox Switches wired asynchronously to FlatpakBackend::set_user_override
    let app_id = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.pkg_name.clone())
        .unwrap_or_else(|| bundle.app.canonical_id.clone());

    let static_group = plain_pref_group(
        "Static Sandbox Overrides (Flatseal Parity)",
        Some(
            "Changes write atomically to ~/.local/share/flatpak/overrides/<app-id> and apply on next app launch.",
        ),
    );

    let (
        init_home,
        init_net,
        init_dri,
        init_wayland,
        init_x11,
        can_edit,
        base_has_x11,
        raw_summary,
    ) = match &bundle.effective_perms {
        Some(eff) => {
            let s = &eff.effective;
            (
                s.filesystems.contains("home") || s.filesystems.contains("home:rw"),
                s.shared.contains("network"),
                s.devices.contains("dri"),
                s.sockets.contains("wayland"),
                s.sockets.contains("fallback-x11") || s.sockets.contains("x11"),
                bundle.is_installed,
                eff.base.sockets.contains("x11"),
                format_effective_context(eff),
            )
        }
        None => {
            let has = |cat: &str, tgt: &str| {
                bundle
                    .static_perms
                    .iter()
                    .any(|p| p.perm_category == cat && p.perm_target.starts_with(tgt))
            };
            (
                has("filesystem", "home"),
                has("share", "network"),
                has("device", "dri"),
                has("socket", "wayland"),
                has("socket", "fallback-x11") || has("socket", "x11"),
                false,
                has("socket", "x11"),
                "Install this Flatpak to edit live overrides.".to_string(),
            )
        }
    };

    let updating_guard = Rc::new(Cell::new(false));

    // Create the Power Mode Raw Context label up front so switches & Reset update it dynamically.
    let raw_ctx_label = gtk4::Label::builder()
        .label(&raw_summary)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["boreal-code", "jx-mono", "caption"])
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    let raw_lbl_weak = raw_ctx_label.downgrade();

    let sw_home = make_perm_switch(
        "Home Folder (filesystem=home)",
        "Static read/write access to your entire $HOME directory",
        init_home,
        can_edit,
    );
    switch_row_icon(&sw_home, "boreal-folder-symbolic");
    let sw_net = make_perm_switch(
        "Network Access (share=network)",
        "Allow outbound and local network connections",
        init_net,
        can_edit,
    );
    switch_row_icon(&sw_net, "boreal-globe-symbolic");
    let sw_dri = make_perm_switch(
        "GPU Acceleration (device=dri)",
        "Hardware OpenGL / Vulkan / VA-API acceleration",
        init_dri,
        can_edit,
    );
    switch_row_icon(&sw_dri, "boreal-gpu-symbolic");
    let sw_wayland = make_perm_switch(
        "Wayland Windowing (socket=wayland)",
        "Native Wayland display socket",
        init_wayland,
        can_edit,
    );
    switch_row_icon(&sw_wayland, "boreal-wayland-symbolic");
    let sw_x11 = make_perm_switch(
        "X11 Fallback (socket=fallback-x11 / x11)",
        "Legacy XWayland fallback; disabling revokes both fallback-x11 and x11 sockets",
        init_x11,
        can_edit,
    );
    switch_row_icon(&sw_x11, "boreal-wayland-symbolic");

    wire_perm_switch(
        ctx,
        &sw_home,
        &app_id,
        &updating_guard,
        raw_lbl_weak.clone(),
        |active| {
            let mut d = PermissionOverrideDiff::default();
            if active {
                d.filesystems_add.push("home".to_string());
            } else {
                d.filesystems_remove.push("home".to_string());
            }
            d
        },
    );
    wire_perm_switch(
        ctx,
        &sw_net,
        &app_id,
        &updating_guard,
        raw_lbl_weak.clone(),
        |active| {
            let mut d = PermissionOverrideDiff::default();
            if active {
                d.shared_add.push("network".to_string());
            } else {
                d.shared_remove.push("network".to_string());
            }
            d
        },
    );
    wire_perm_switch(
        ctx,
        &sw_dri,
        &app_id,
        &updating_guard,
        raw_lbl_weak.clone(),
        |active| {
            let mut d = PermissionOverrideDiff::default();
            if active {
                d.devices_add.push("dri".to_string());
            } else {
                d.devices_remove.push("dri".to_string());
            }
            d
        },
    );
    wire_perm_switch(
        ctx,
        &sw_wayland,
        &app_id,
        &updating_guard,
        raw_lbl_weak.clone(),
        |active| {
            let mut d = PermissionOverrideDiff::default();
            if active {
                d.sockets_add.push("wayland".to_string());
            } else {
                d.sockets_remove.push("wayland".to_string());
            }
            d
        },
    );
    wire_perm_switch(
        ctx,
        &sw_x11,
        &app_id,
        &updating_guard,
        raw_lbl_weak.clone(),
        move |active| build_x11_override_diff(active, base_has_x11),
    );

    static_group.add(&sw_home);
    static_group.add(&sw_net);
    static_group.add(&sw_dri);
    static_group.add(&sw_wayland);
    static_group.add(&sw_x11);

    // `[Reset to Defaults]` button (runs off-thread and dynamically updates switches + Raw Context)
    let reset_row = plain_action_row(
        "Reset User Overrides",
        Some("Remove ~/.local/share/flatpak/overrides/<app-id> and restore manifest defaults"),
    );
    let reset_btn = gtk4::Button::builder()
        .label("Reset to Defaults")
        .valign(gtk4::Align::Center)
        .sensitive(can_edit)
        .tooltip_text(if can_edit {
            "Delete user permission overrides and restore manifest defaults"
        } else {
            "Install this Flatpak first to manage permission overrides"
        })
        .build();
    {
        let ctx_r = Rc::clone(ctx);
        let id_r = app_id.clone();
        let guard = Rc::clone(&updating_guard);
        let sws = (
            sw_home.downgrade(),
            sw_net.downgrade(),
            sw_dri.downgrade(),
            sw_wayland.downgrade(),
            sw_x11.downgrade(),
        );
        let raw_w = raw_lbl_weak.clone();

        reset_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_weak = btn.downgrade();
            let ctx_weak = Rc::downgrade(&ctx_r);
            let id_bg = id_r.clone();
            let guard_c = Rc::clone(&guard);
            let sws_c = sws.clone();
            let raw_c = raw_w.clone();

            ctx_r.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let fp = FlatpakBackend::new();
                        let removed = fp.reset_user_overrides(&id_bg).map_err(|e| e.to_string())?;
                        let eff = fp.get_effective_permissions(&id_bg).ok();
                        Ok::<(bool, Option<EffectivePermissions>), String>((removed, eff))
                    })
                    .await
                    .map_err(|e| format!("Reset task failed: {e}"))?
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let Some(ctx) = ctx_weak.upgrade() else {
                        return;
                    };
                    match res {
                        Ok((removed, eff_opt)) => {
                            if let Some(eff) = eff_opt {
                                guard_c.set(true);
                                if let Some(sw) = sws_c.0.upgrade() {
                                    sw.set_active(
                                        eff.effective.filesystems.contains("home")
                                            || eff.effective.filesystems.contains("home:rw"),
                                    );
                                }
                                if let Some(sw) = sws_c.1.upgrade() {
                                    sw.set_active(eff.effective.shared.contains("network"));
                                }
                                if let Some(sw) = sws_c.2.upgrade() {
                                    sw.set_active(eff.effective.devices.contains("dri"));
                                }
                                if let Some(sw) = sws_c.3.upgrade() {
                                    sw.set_active(eff.effective.sockets.contains("wayland"));
                                }
                                if let Some(sw) = sws_c.4.upgrade() {
                                    sw.set_active(
                                        eff.effective.sockets.contains("fallback-x11")
                                            || eff.effective.sockets.contains("x11"),
                                    );
                                }
                                guard_c.set(false);

                                if let Some(lbl) = raw_c.upgrade() {
                                    lbl.set_label(&format_effective_context(&eff));
                                }
                            }
                            ctx.toast(if removed {
                                "User overrides reset to manifest defaults"
                            } else {
                                "Already using default manifest permissions"
                            });
                        }
                        Err(err) => ctx.toast(&format!("Reset failed: {err}")),
                    }
                },
            );
        });
    }
    row_icon(&reset_row, "boreal-rollback-symbolic");
    reset_row.add_suffix(&reset_btn);
    static_group.add(&reset_row);

    // 1-click Blurry Electron Wayland Scaling Fix-It shortcut (disabled when not installed)
    let wayland_fix_row = plain_action_row(
        "Fix Blurry Electron on Wayland",
        Some(
            "Apply ELECTRON_OZONE_PLATFORM_HINT=auto + sockets=wayland;fallback-x11; (or hardened !x11).",
        ),
    );
    let wayland_fix_btn = gtk4::Button::builder()
        .label("Wayland Fix-It…")
        .valign(gtk4::Align::Center)
        .sensitive(bundle.is_installed)
        .tooltip_text(if bundle.is_installed {
            "Apply crisp native Wayland scaling overrides for Electron / Chromium apps"
        } else {
            "Install this Flatpak first before applying Wayland scaling overrides"
        })
        .build();
    row_icon(&wayland_fix_row, "boreal-fixit-symbolic");
    wayland_fix_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open Fix Blurry Electron on Wayland dialog",
    )]);
    {
        let ctx_w = Rc::clone(ctx);
        let id_w = app_id.clone();
        let name_w = bundle.app.display_name.clone();
        wayland_fix_btn.connect_clicked(move |_| {
            open_fixit_dialog(
                &ctx_w,
                FixItScenario::BlurryElectronWayland {
                    app_id: id_w.clone(),
                    display_name: name_w.clone(),
                },
                FixItCallbacks::default(),
            );
        });
    }
    wayland_fix_row.add_suffix(&wayland_fix_btn);
    static_group.add(&wayland_fix_row);
    col.append(&static_group);

    if ctx.is_power_mode() {
        let raw_exp = plain_expander_row("Raw Effective Flatpak Context (Power Mode)", None);
        raw_exp.add_row(&raw_ctx_label);
        let raw_group = plain_pref_group("", None);
        raw_group.add(&raw_exp);
        col.append(&raw_group);
    }

    col
}

fn make_perm_switch(title: &str, subtitle: &str, active: bool, sensitive: bool) -> adw::SwitchRow {
    let row = plain_switch_row(title, Some(subtitle), active);
    row.set_sensitive(sensitive);
    if !sensitive {
        row.set_tooltip_text(Some("Install this Flatpak first to toggle live overrides"));
    }
    row.update_property(&[gtk4::accessible::Property::Label(title)]);
    row
}

fn wire_perm_switch(
    ctx: &Rc<AppContext>,
    row: &adw::SwitchRow,
    app_id: &str,
    guard: &Rc<Cell<bool>>,
    raw_lbl_weak: glib::WeakRef<gtk4::Label>,
    build_diff: impl Fn(bool) -> PermissionOverrideDiff + 'static,
) {
    let ctx = Rc::clone(ctx);
    let id = app_id.to_string();
    let guard = Rc::clone(guard);

    row.connect_active_notify(move |sw| {
        if guard.get() {
            return;
        }
        let new_active = sw.is_active();
        let prev_active = !new_active;
        let diff = build_diff(new_active);

        sw.set_sensitive(false);
        let sw_weak = sw.downgrade();
        let ctx_weak = Rc::downgrade(&ctx);
        let guard_c = Rc::clone(&guard);
        let raw_c = raw_lbl_weak.clone();
        let id_bg = id.clone();
        let id_ui = id.clone();

        ctx.spawn_bg(
            async move {
                tokio::task::spawn_blocking(move || {
                    let fp = FlatpakBackend::new();
                    fp.set_user_override(&id_bg, &diff)
                        .map_err(|e| e.to_string())?;
                    Ok::<Option<EffectivePermissions>, String>(
                        fp.get_effective_permissions(&id_bg).ok(),
                    )
                })
                .await
                .map_err(|e| format!("Override task failed: {e}"))?
            },
            move |res| {
                let sw_opt = sw_weak.upgrade();
                if let Some(ref sw_live) = sw_opt {
                    sw_live.set_sensitive(true);
                }
                let Some(ctx) = ctx_weak.upgrade() else {
                    return;
                };
                match res {
                    Ok(eff_opt) => {
                        if let (Some(eff), Some(lbl)) = (eff_opt, raw_c.upgrade()) {
                            lbl.set_label(&format_effective_context(&eff));
                        }
                        ctx.toast(&format!("Saved Flatpak permission override for {id_ui}"));
                    }
                    Err(err) => {
                        if let Some(sw_live) = sw_opt {
                            guard_c.set(true);
                            sw_live.set_active(prev_active);
                            guard_c.set(false);
                        }
                        ctx.toast(&format!("Failed to write override: {err}"));
                    }
                }
            },
        );
    });
}

/// Tab 3: Live Warehouse-Parity Storage, CoW Snapshots & Clean Uninstall ("Zap").
/// For non-Flatpak packages (RPM, Homebrew, AppImage), hides Flatpak `~/.var/app` controls
/// and shows accurate native package storage details instead.
fn build_tab_storage(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();

    let source_kind = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.source_kind)
        .unwrap_or(SourceKind::Flatpak);
    let is_flatpak = source_kind == SourceKind::Flatpak;

    let app_bytes = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.install_bytes.max(0) as u64)
        .unwrap_or(0);
    let download_bytes = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.download_bytes.max(0) as u64)
        .unwrap_or(0);

    // Non-Flatpak view (RPM, Homebrew, AppImage, Distrobox): honest storage info, no ~/.var/app
    if !is_flatpak {
        let stats_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(12)
            .row_spacing(12)
            .build();

        let inst_txt = if app_bytes > 0 {
            format_bytes(app_bytes)
        } else {
            "Unknown".to_string()
        };
        let dl_txt = if download_bytes > 0 {
            format_bytes(download_bytes)
        } else {
            "N/A".to_string()
        };
        let fmt_label = match source_kind {
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => "Fedora RPM",
            SourceKind::Homebrew => "Homebrew Formula",
            SourceKind::AppImage => "AppImage Bundle",
            SourceKind::Distrobox => "Distrobox Container",
            SourceKind::Flatpak => "Flatpak",
        };
        let scope_note = bundle
            .primary_pkg
            .as_ref()
            .map(|p| format!("{} · {}", p.origin, p.scope.as_str()))
            .unwrap_or_else(|| "host".to_string());

        append_flow_item(
            &stats_flow,
            &jx_stat_card("INSTALLED SIZE", &inst_txt, Some(&scope_note)),
        );
        append_flow_item(
            &stats_flow,
            &jx_stat_card("DOWNLOAD SIZE", &dl_txt, Some("Package archive")),
        );
        append_flow_item(
            &stats_flow,
            &jx_stat_card("PACKAGE FORMAT", fmt_label, Some("Native storage layout")),
        );
        col.append(&stats_flow);

        let info_detail = match source_kind {
            SourceKind::Homebrew => {
                "Homebrew formulae install into the Linuxbrew Cellar prefix and store settings under standard XDG directories (~/.config, ~/.local/share). Flatpak ~/.var/app snapshots do not apply."
            }
            SourceKind::AppImage => {
                "AppImage bundles are self-contained executables and store user settings in standard host XDG directories rather than ~/.var/app."
            }
            SourceKind::Distrobox => {
                "Distrobox packages run inside a container sharing your home directory; Flatpak ~/.var/app snapshots do not apply."
            }
            _ => {
                "System RPM packages install files under /usr and store user settings in ~/.config and ~/.local/share. Flatpak ~/.var/app data snapshots and Zap controls apply only to Flatpak packages."
            }
        };
        col.append(&jx_alert(
            "info",
            "boreal-storage-symbolic",
            &format!("{fmt_label} Storage Layout"),
            Some(info_detail),
        ));

        let remove_group = plain_pref_group("Danger Zone — Package Removal", None);
        let remove_row = plain_action_row(
            "Uninstall Package",
            Some("Remove this package from your system without modifying host ~/.config files."),
        );
        let remove_btn = gtk4::Button::builder()
            .label("Remove Package…")
            .valign(gtk4::Align::Center)
            .sensitive(bundle.is_installed)
            .tooltip_text(if bundle.is_installed {
                "Preview and uninstall this package"
            } else {
                "This package is not currently installed"
            })
            .css_classes(["destructive-action"])
            .build();
        {
            let ctx_z = Rc::clone(ctx);
            let bundle_z = Rc::clone(bundle);
            remove_btn.connect_clicked(move |_| open_zap_uninstall_dialog(&ctx_z, &bundle_z));
        }
        row_icon(&remove_row, "boreal-trash-symbolic");
        remove_row.add_suffix(&remove_btn);
        remove_group.add(&remove_row);
        col.append(&remove_group);
        return col;
    }

    // Flatpak Storage Footprint + Async ~/.var/app Scan + CoW Snapshots + Zap
    let app_id = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.pkg_name.clone())
        .unwrap_or_else(|| bundle.app.canonical_id.clone());
    let var_app_dir = FlatpakBackend::new().paths().var_app_dir.join(&app_id);
    let runtime_bytes = bundle.runtime_bytes;

    // Visual Footprint Card (.jx-panel) populated asynchronously
    let fp_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .css_classes(["jx-panel"])
        .build();
    fp_card.append(&jx_section_overline("STORAGE FOOTPRINT"));
    fp_card.append(
        &gtk4::Label::builder()
            .label("Storage Footprint Breakdown")
            .xalign(0.0)
            .css_classes(["title-4"])
            .build(),
    );

    let fp_body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    fp_body.append(&build_inline_spinner("Measuring ~/.var/app disk usage…"));
    fp_card.append(&fp_body);
    col.append(&fp_card);

    // CoW Snapshots Group
    let snap_group = plain_pref_group(
        "App Data Snapshots (Btrfs CoW / tar.zst)",
        Some(
            "Instant reflink snapshot of ~/.var/app/<id> and Flatpak overrides before major changes.",
        ),
    );

    let take_row = plain_action_row(
        "Take CoW Snapshot Now",
        Some(&format!("Directory: {}", var_app_dir.display())),
    );
    let take_btn = gtk4::Button::builder()
        .label("Take CoW Snapshot")
        .valign(gtk4::Align::Center)
        .sensitive(false)
        .tooltip_text("Checking whether ~/.var/app data exists…")
        .css_classes(["suggested-action"])
        .build();
    row_icon(&take_row, "boreal-snapshot-symbolic");
    take_row.add_suffix(&take_btn);
    snap_group.add(&take_row);

    let snap_list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    snap_list_box.append(&build_inline_spinner("Loading snapshots…"));

    // Async storage footprint scan (off GTK main thread)
    let refresh_footprint: Rc<dyn Fn()> = {
        let ctx_f = Rc::clone(ctx);
        let var_dir = var_app_dir.clone();
        let fp_body_weak = fp_body.downgrade();
        let take_btn_weak = take_btn.downgrade();
        let is_installed = bundle.is_installed;

        Rc::new(move || {
            let dir_bg = var_dir.clone();
            let body_w = fp_body_weak.clone();
            let take_w = take_btn_weak.clone();
            ctx_f.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let var_exists = dir_bg.is_dir();
                        let (cache_bytes, cache_trunc) = quick_dir_bytes(&dir_bg.join("cache"));
                        let (total_var_bytes, total_trunc) = quick_dir_bytes(&dir_bg);
                        let data_bytes = total_var_bytes.saturating_sub(cache_bytes);
                        (
                            var_exists,
                            data_bytes,
                            cache_bytes,
                            cache_trunc || total_trunc,
                        )
                    })
                    .await
                    .ok()
                },
                move |scan_opt| {
                    let Some((var_exists, data_bytes, cache_bytes, truncated)) = scan_opt else {
                        return;
                    };
                    if let Some(btn) = take_w.upgrade() {
                        let can_snap = is_installed && var_exists;
                        btn.set_sensitive(can_snap);
                        btn.set_tooltip_text(Some(if can_snap {
                            "Take a copy-on-write snapshot of ~/.var/app data and overrides"
                        } else if !is_installed {
                            "Install this Flatpak first before taking data snapshots"
                        } else {
                            "Launch this Flatpak once so ~/.var/app data exists before taking a snapshot"
                        }));
                    }
                    let Some(body) = body_w.upgrade() else {
                        return;
                    };
                    render_proportional_storage_bar(
                        &body,
                        app_bytes,
                        data_bytes,
                        cache_bytes,
                        runtime_bytes,
                        truncated,
                    );
                },
            );
        })
    };

    // Async snapshot list loader (off GTK main thread)
    let refresh_snaps: Rc<dyn Fn()> = {
        let ctx_s = Rc::clone(ctx);
        let id_s = app_id.clone();
        let display_name_s = bundle.app.display_name.clone();
        let snap_list_weak = snap_list_box.downgrade();
        let refresh_fp = Rc::clone(&refresh_footprint);

        Rc::new(move || {
            let Some(list_box) = snap_list_weak.upgrade() else {
                return;
            };
            clear_box(&list_box);
            list_box.append(&build_inline_spinner("Loading snapshots…"));

            let id_bg = id_s.clone();
            let ctx_weak = Rc::downgrade(&ctx_s);
            let list_w = snap_list_weak.clone();
            let app_name = display_name_s.clone();
            let refresh_fp_c = Rc::clone(&refresh_fp);

            ctx_s.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let fp = FlatpakBackend::new();
                        fp.list_snapshots(Some(&id_bg)).unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |snaps| {
                    let (Some(ctx), Some(list_box)) = (ctx_weak.upgrade(), list_w.upgrade()) else {
                        return;
                    };
                    clear_box(&list_box);

                    if snaps.is_empty() {
                        list_box.append(&jx_empty_state(
                            "boreal-storage-symbolic",
                            "No Snapshots Yet",
                            "Take a copy-on-write snapshot of ~/.var/app before editing settings or migrating sources.",
                            None,
                        ));
                    } else {
                        let g = plain_pref_group("", None);
                        for snap in snaps {
                            let mode_txt = match snap.storage_mode {
                                SnapshotStorageMode::BtrfsReflink => "Btrfs CoW",
                                SnapshotStorageMode::TarZst => "tar.zst",
                            };
                            let digest_prefix: String =
                                snap.sha256_digest.chars().take(12).collect();
                            let row = plain_action_row(
                                &format!(
                                    "{} ({mode_txt})",
                                    format_timestamp_short(snap.created_at)
                                ),
                                Some(&format!(
                                    "ID: {} · {} · SHA256 {digest_prefix}…",
                                    snap.snapshot_id,
                                    format_bytes(snap.original_bytes),
                                )),
                            );
                            row_icon(&row, "boreal-snapshot-symbolic");
                            let restore_btn = gtk4::Button::builder()
                                .label("Restore…")
                                .valign(gtk4::Align::Center)
                                .tooltip_text(
                                    "Restore this snapshot (prompts before overwriting live app data)",
                                )
                                .build();
                            restore_btn.update_property(&[gtk4::accessible::Property::Label(
                                &format!("Restore snapshot {}", snap.snapshot_id),
                            )]);

                            let ctx_r = Rc::clone(&ctx);
                            let app_id_r = snap.app_id.clone();
                            let snap_id_r = snap.snapshot_id.clone();
                            let orig_bytes_r = snap.original_bytes;
                            let app_name_r = app_name.clone();
                            let refresh_fp_r = Rc::clone(&refresh_fp_c);

                            restore_btn.connect_clicked(move |_| {
                                confirm_and_restore_snapshot(
                                    &ctx_r,
                                    &app_name_r,
                                    &app_id_r,
                                    &snap_id_r,
                                    orig_bytes_r,
                                    Rc::clone(&refresh_fp_r),
                                );
                            });
                            row.add_suffix(&restore_btn);
                            g.add(&row);
                        }
                        list_box.append(&g);
                    }
                },
            );
        })
    };

    refresh_footprint();
    refresh_snaps();

    {
        let ctx_t = Rc::clone(ctx);
        let id_t = app_id.clone();
        let refresh = Rc::clone(&refresh_snaps);
        take_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_weak = btn.downgrade();
            let ctx_weak = Rc::downgrade(&ctx_t);
            let id_bg = id_t.clone();
            let refresh_c = Rc::clone(&refresh);

            ctx_t.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let fp = FlatpakBackend::new();
                        fp.snapshot_app_data(&id_bg, Some("Manual Boreal GUI snapshot"))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| format!("Snapshot task failed: {e}"))?
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let Some(ctx) = ctx_weak.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(snap) => {
                            ctx.toast(&format!(
                                "Snapshot {} created ({})",
                                snap.snapshot_id,
                                format_bytes(snap.original_bytes)
                            ));
                            refresh_c();
                        }
                        Err(err) => ctx.toast(&format!("Snapshot failed: {err}")),
                    }
                },
            );
        });
    }

    col.append(&snap_group);
    col.append(&snap_list_box);

    // Clean Uninstall ("Zap") — disabled when not installed
    let zap_group = plain_pref_group("Danger Zone — Clean Uninstall (\"Zap\")", None);
    let zap_row = plain_action_row(
        "Clean Uninstall & Residual Data Control",
        Some(
            "Choose explicitly whether to remove the binary, cache, and personal ~/.var/app data.",
        ),
    );
    row_icon(&zap_row, "boreal-trash-symbolic");
    let zap_btn = gtk4::Button::builder()
        .label("Clean Uninstall (\"Zap\")…")
        .valign(gtk4::Align::Center)
        .sensitive(bundle.is_installed)
        .tooltip_text(if bundle.is_installed {
            "Choose which binary, cache, and personal data directories to remove"
        } else {
            "Install this app first before running Clean Uninstall"
        })
        .css_classes(["destructive-action"])
        .build();
    zap_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Clean Uninstall options for {}",
        bundle.app.display_name
    ))]);
    {
        let ctx_z = Rc::clone(ctx);
        let bundle_z = Rc::clone(bundle);
        zap_btn.connect_clicked(move |_| open_zap_uninstall_dialog(&ctx_z, &bundle_z));
    }
    zap_row.add_suffix(&zap_btn);
    zap_group.add(&zap_row);
    col.append(&zap_group);

    col
}

fn render_proportional_storage_bar(
    container: &gtk4::Box,
    app_bytes: u64,
    data_bytes: u64,
    cache_bytes: u64,
    runtime_bytes: u64,
    truncated: bool,
) {
    clear_box(container);

    let segments = [
        ("seg-app", app_bytes),
        ("seg-data", data_bytes),
        ("seg-cache", cache_bytes),
        ("seg-runtime", runtime_bytes),
    ];
    let spans = compute_storage_segment_spans(&segments);

    let bar = gtk4::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(0)
        .hexpand(true)
        .overflow(gtk4::Overflow::Hidden)
        .css_classes(["boreal-storage-bar"])
        .build();
    bar.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Storage breakdown: App {}, User Data {}, Cache {}, Runtime {}",
        format_bytes(app_bytes),
        format_bytes(data_bytes),
        format_bytes(cache_bytes),
        format_bytes(runtime_bytes),
    ))]);

    let mut col_offset = 0i32;
    for (css, span) in &spans {
        let seg = gtk4::Box::builder()
            .hexpand(true)
            .css_classes([*css])
            .build();
        bar.attach(&seg, col_offset, 0, *span, 1);
        col_offset += *span;
    }
    container.append(&bar);

    // Wrapping legend so size pills never clip on narrow viewports
    let legend = make_wrapping_flow(8, 8);
    let prefix = if truncated { "≥ " } else { "" };

    let app_pill = build_pill(
        &format!("App: {}", format_bytes(app_bytes)),
        "pill-accent",
        None,
    );
    app_pill.add_css_class("jx-mono");
    append_flow_item(&legend, &app_pill);

    let data_pill = build_pill(
        &format!("User Data: {prefix}{}", format_bytes(data_bytes)),
        "pill-safe",
        None,
    );
    data_pill.add_css_class("jx-mono");
    append_flow_item(&legend, &data_pill);

    let cache_pill = build_pill(
        &format!("Cache: {prefix}{}", format_bytes(cache_bytes)),
        "pill-warn",
        None,
    );
    cache_pill.add_css_class("jx-mono");
    append_flow_item(&legend, &cache_pill);

    if runtime_bytes > 0 {
        let rt_pill = build_pill(
            &format!("Runtime (shared): {}", format_bytes(runtime_bytes)),
            "pill-info",
            None,
        );
        rt_pill.add_css_class("jx-mono");
        append_flow_item(&legend, &rt_pill);
    }

    container.append(&legend);
}

fn confirm_and_restore_snapshot(
    ctx: &Rc<AppContext>,
    display_name: &str,
    app_id: &str,
    snapshot_id: &str,
    original_bytes: u64,
    on_restored: Rc<dyn Fn()>,
) {
    let body = format!(
        "Restoring snapshot {} ({}) will overwrite live settings and files in ~/.var/app/{}. Close {} before continuing.",
        snapshot_id,
        format_bytes(original_bytes),
        app_id,
        display_name
    );
    let dlg = plain_alert_dialog("Overwrite Live App Data?", &body);
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("restore", "Overwrite & Restore");
    dlg.set_response_appearance("restore", adw::ResponseAppearance::Destructive);
    dlg.set_default_response(Some("cancel"));
    dlg.set_close_response("cancel");

    let parent: gtk4::Widget = ctx
        .window_widget()
        .unwrap_or_else(|| ctx.nav_view.clone().upcast::<gtk4::Widget>());

    let ctx_c = Rc::clone(ctx);
    let app_id_owned = app_id.to_string();
    let snap_id_owned = snapshot_id.to_string();

    dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
        if resp != "restore" {
            return;
        }
        let ctx_weak = Rc::downgrade(&ctx_c);
        let id_bg = app_id_owned.clone();
        let snap_bg = snap_id_owned.clone();
        let refresh = Rc::clone(&on_restored);

        ctx_c.spawn_bg(
            async move {
                tokio::task::spawn_blocking(move || {
                    let fp = FlatpakBackend::new();
                    fp.restore_snapshot(&id_bg, &snap_bg)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| format!("Restore task failed: {e}"))?
            },
            move |res| {
                let Some(ctx) = ctx_weak.upgrade() else {
                    return;
                };
                match res {
                    Ok(()) => {
                        ctx.toast("Snapshot restored cleanly!");
                        refresh();
                    }
                    Err(err) => ctx.toast(&format!("Restore failed: {err}")),
                }
            },
        );
    });
}

/// Clean Uninstall ("Zap") `plain_alert_dialog` (`.jx` themed, non-markup).
/// Honors `take_snap`, `delete_data`, and `clear_cache` even when `remove_bin` is unchecked,
/// and hides Flatpak `~/.var/app` options for non-Flatpak packages.
fn open_zap_uninstall_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    let Some(pkg) = bundle.primary_pkg.clone() else {
        ctx.toast("No installed package record found to remove.");
        return;
    };

    let is_flatpak = pkg.source_kind == SourceKind::Flatpak;
    let parent: gtk4::Widget = ctx
        .window_widget()
        .unwrap_or_else(|| ctx.nav_view.clone().upcast::<gtk4::Widget>());

    if !is_flatpak {
        let removal_notice = boreal_core::notices::contextual_notice(
            ContextualNoticeKind::DestructiveUninstallation,
        );
        let dlg = plain_alert_dialog(
            &format!("Remove {}?", bundle.app.display_name),
            &format!(
                "This will uninstall {} ({} · {}). Personal host configuration files in ~/.config are kept untouched.\n\n{}: {}",
                pkg.pkg_name,
                pkg.origin,
                pkg.source_kind.as_str(),
                removal_notice.title,
                removal_notice.detail
            ),
        );
        dlg.add_response("cancel", "Cancel");
        dlg.add_response("remove", "Remove Package");
        dlg.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dlg.set_default_response(Some("cancel"));
        dlg.set_close_response("cancel");

        let ctx_c = Rc::clone(ctx);
        let app_name = bundle.app.display_name.clone();
        dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
            if resp != "remove" {
                return;
            }
            match pkg.source_kind {
                SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => {
                    let freed = -(pkg.install_bytes.max(0));
                    let spec = TxPreviewSpec {
                        title: format!("Remove {app_name}"),
                        subtitle: "Review the pre-commit removal diff and live console output before executing.".to_string(),
                        action: TxActionKind::RpmRemove {
                            targets: vec![pkg.pkg_name.clone()],
                        },
                        items: vec![TxDiffItem {
                            section: TxDiffSection::Removing,
                            name: format!("{} ({})", pkg.pkg_name, pkg.arch),
                            detail: format!("{} ({})", pkg.origin, pkg.source_kind.as_str()),
                            download_bytes: 0,
                            disk_delta_bytes: freed,
                        }],
                        total_download_bytes: 0,
                        net_disk_delta_bytes: freed,
                        supports_recommends_toggle: false,
                        initial_include_recommends: true,
                        primary_button_label: "Confirm Remove".to_string(),
                        destructive: true,
                    };
                    open_tx_dialog(&ctx_c, spec);
                }
                SourceKind::Homebrew => {
                    let formula = pkg.pkg_name.clone();
                    let job = ctx_c.start_activity(format!("Uninstall {formula}"), "homebrew");
                    let ctx_weak = Rc::downgrade(&ctx_c);
                    ctx_c.spawn_bg(
                        async move {
                            let brew_bin = DevToolsBackend::brew_path()
                                .map(|p| p.to_string_lossy().to_string())
                                .unwrap_or_else(|| "brew".to_string());
                            let out = tokio::process::Command::new(&brew_bin)
                                .args(["uninstall", "--", &formula])
                                .output()
                                .await
                                .map_err(|e| format!("Unable to run brew uninstall: {e}"))?;
                            if out.status.success() {
                                Ok(format!("Removed Homebrew formula {formula}"))
                            } else {
                                let err = String::from_utf8_lossy(&out.stderr);
                                let line = err.lines().last().unwrap_or("brew uninstall failed");
                                Err(line.to_string())
                            }
                        },
                        move |res| {
                            if let Some(ctx) = ctx_weak.upgrade() {
                                match res {
                                    Ok(msg) => {
                                        ctx.finish_activity(job, true, &msg);
                                        ctx.toast(&msg);
                                        ctx.notify_tx_finished();
                                    }
                                    Err(err) => {
                                        ctx.finish_activity(job, false, &err);
                                        ctx.toast(&err);
                                    }
                                }
                            }
                        },
                    );
                }
                SourceKind::AppImage => {
                    let ai_id = pkg.pkg_name.clone();
                    let job =
                        ctx_c.start_activity(format!("Remove AppImage {app_name}"), "appimage");
                    let ctx_weak = Rc::downgrade(&ctx_c);
                    ctx_c.spawn_bg(
                        async move {
                            LocalAppImageBackend::new()
                                .uninstall(&ai_id, true)
                                .await
                                .map(|_| format!("Removed managed AppImage {ai_id}"))
                                .map_err(|e| format!("AppImage removal failed: {e}"))
                        },
                        move |res| {
                            if let Some(ctx) = ctx_weak.upgrade() {
                                match res {
                                    Ok(msg) => {
                                        ctx.finish_activity(job, true, &msg);
                                        ctx.toast(&msg);
                                        ctx.notify_tx_finished();
                                    }
                                    Err(err) => {
                                        ctx.finish_activity(job, false, &err);
                                        ctx.toast(&err);
                                    }
                                }
                            }
                        },
                    );
                }
                SourceKind::Distrobox => {
                    ctx_c.toast(&format!(
                        "Remove {} inside Distrobox via CLI & Dev Tools.",
                        app_name
                    ));
                }
                SourceKind::Flatpak => unreachable!(),
            }
        });
        return;
    }

    // Flatpak 4-option Clean Uninstall ("Zap") dialog
    let extra = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .margin_top(8)
        .build();
    extra.append(&contextual_notice_alert(
        ContextualNoticeKind::DestructiveUninstallation,
    ));

    let cb_binary = gtk4::CheckButton::builder()
        .label("Remove application binary / package")
        .active(true)
        .build();
    let cb_cache = gtk4::CheckButton::builder()
        .label("Delete application cache files (~/.var/app/.../cache)")
        .active(true)
        .build();
    let cb_data = gtk4::CheckButton::builder()
        .label("Delete personal settings & user data (~/.var/app) [irreversible]")
        .active(false)
        .build();
    let cb_snap = gtk4::CheckButton::builder()
        .label("Take a CoW safety snapshot before removing data")
        .active(true)
        .build();

    extra.append(&cb_binary);
    extra.append(&cb_cache);
    extra.append(&cb_data);
    extra.append(&cb_snap);

    let dlg = plain_alert_dialog(
        &format!("Clean Uninstall — {}", bundle.app.display_name),
        "Personal settings & data are preserved by default unless explicitly checked below.",
    );
    dlg.set_extra_child(Some(&extra));
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("uninstall", "Remove Selected");
    dlg.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
    dlg.set_default_response(Some("cancel"));
    dlg.set_close_response("cancel");

    let ctx_c = Rc::clone(ctx);
    let app_name = bundle.app.display_name.clone();

    dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
        if resp != "uninstall" {
            return;
        }
        let remove_bin = cb_binary.is_active();
        let delete_data = cb_data.is_active();
        let take_snap = cb_snap.is_active();
        let clear_cache = cb_cache.is_active();

        if !remove_bin {
            if !clear_cache && !delete_data && !take_snap {
                ctx_c.toast("No removal or cleanup action selected.");
                return;
            }
            let app_id_bg = pkg.pkg_name.clone();
            let app_name_ui = app_name.clone();
            let ctx_weak = Rc::downgrade(&ctx_c);

            ctx_c.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || {
                        run_flatpak_data_cleanup_only(
                            &app_id_bg,
                            take_snap,
                            clear_cache,
                            delete_data,
                        )
                    })
                    .await
                    .map_err(|e| format!("Cleanup task failed: {e}"))?
                },
                move |res| {
                    let Some(ctx) = ctx_weak.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(summary) => {
                            ctx.toast(&format!("{app_name_ui} (binary retained): {summary}"));
                            ctx.notify_tx_finished();
                        }
                        Err(err) => ctx.toast(&format!("Cleanup failed: {err}")),
                    }
                },
            );
            return;
        }

        let freed = -(pkg.install_bytes.max(0));
        let spec = TxPreviewSpec {
            title: format!("Remove {app_name}"),
            subtitle:
                "Review the pre-commit removal diff and live console output before executing."
                    .to_string(),
            action: TxActionKind::FlatpakRemove {
                display_name: app_name.clone(),
                app_id: pkg.pkg_name.clone(),
                scope: pkg.scope,
                clear_cache,
                delete_data,
                snapshot_first: take_snap,
            },
            items: vec![TxDiffItem {
                section: TxDiffSection::Removing,
                name: format!("{} ({})", pkg.pkg_name, pkg.arch),
                detail: format!(
                    "{} ({}) · zap_data={delete_data} · snapshot_first={take_snap}",
                    pkg.origin,
                    pkg.scope.as_str()
                ),
                download_bytes: 0,
                disk_delta_bytes: freed,
            }],
            total_download_bytes: 0,
            net_disk_delta_bytes: freed,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Confirm Remove".to_string(),
            destructive: true,
        };
        open_tx_dialog(&ctx_c, spec);
    });
}

fn run_flatpak_data_cleanup_only(
    app_id: &str,
    take_snap: bool,
    clear_cache: bool,
    delete_data: bool,
) -> Result<String, String> {
    let fp = FlatpakBackend::new();
    let var_app_dir = fp.paths().var_app_dir.join(app_id);
    let cache_dir = var_app_dir.join("cache");
    let mut actions = Vec::new();

    if take_snap {
        if var_app_dir.is_dir() {
            match fp.snapshot_app_data(app_id, Some("Pre-cleanup safety snapshot")) {
                Ok(snap) => {
                    actions.push(format!("saved snapshot {}", snap.snapshot_id));
                }
                Err(err) => {
                    if delete_data {
                        return Err(format!(
                            "Aborted deleting data because safety snapshot failed: {err}"
                        ));
                    }
                    return Err(format!("Safety snapshot failed: {err}"));
                }
            }
        } else {
            actions.push("no ~/.var/app directory to snapshot".to_string());
        }
    }

    if delete_data {
        if var_app_dir.is_dir() {
            std::fs::remove_dir_all(&var_app_dir)
                .map_err(|e| format!("Failed removing {}: {e}", var_app_dir.display()))?;
            actions.push("deleted ~/.var/app user data".to_string());
        } else {
            actions.push("no ~/.var/app data to delete".to_string());
        }
    } else if clear_cache {
        if cache_dir.is_dir() {
            std::fs::remove_dir_all(&cache_dir)
                .map_err(|e| format!("Failed clearing {}: {e}", cache_dir.display()))?;
            actions.push("cleared cache".to_string());
        } else {
            actions.push("no cache directory to clear".to_string());
        }
    }

    Ok(actions.join(", "))
}

/// Tab 4: Versions & Rollback (EVR/Commit, Async Pin/Unpin + Flatpak Mask, Commit Log + Auto-Mask Rollback).
fn build_tab_versions(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();

    let group = plain_pref_group("Installed Version, Channel & Pinning", None);

    let evr = clean_display_version(
        bundle
            .primary_pkg
            .as_ref()
            .and_then(|p| p.installed_evr.as_deref().or(p.available_evr.as_deref()))
            .unwrap_or("Not installed"),
    );
    let branch = bundle
        .primary_pkg
        .as_ref()
        .map(|p| {
            if p.branch.is_empty() {
                "stable"
            } else {
                p.branch.as_str()
            }
        })
        .unwrap_or("stable");

    let row_ver = plain_action_row(
        "Current Version / Commit",
        Some(&format!("{evr} · Channel/Branch: {branch}")),
    );
    let ver_pill = build_pill(evr, "pill-muted", Some(&format!("Current version {evr}")));
    ver_pill.add_css_class("jx-mono");
    row_icon(&row_ver, "boreal-history-symbolic");
    row_ver.add_suffix(&ver_pill);
    group.add(&row_ver);

    let flatpak_info: Option<(InstallScope, String)> = bundle
        .primary_pkg
        .as_ref()
        .filter(|p| p.source_kind == SourceKind::Flatpak)
        .map(|p| (p.scope, p.pkg_name.clone()));

    let pin_subtitle = if !bundle.is_installed {
        "Install this application first to pin its version."
    } else if flatpak_info.is_some() {
        "Apply a Flatpak update mask and record a version pin in state.db."
    } else {
        "Record a version pin in state.db so Boreal flags future updates."
    };

    let pin_switch = plain_switch_row("Pin Current Version", Some(pin_subtitle), false);
    switch_row_icon(&pin_switch, "boreal-pin-symbolic");
    pin_switch.set_sensitive(false);
    pin_switch.update_property(&[gtk4::accessible::Property::Label("Pin Current Version")]);
    if !bundle.is_installed {
        pin_switch.set_tooltip_text(Some(
            "Install this application first before pinning its version",
        ));
    }
    group.add(&pin_switch);
    col.append(&group);

    let pin_guard = Rc::new(Cell::new(false));

    // Load initial pin & auto-mask status off the GTK main thread
    {
        let paths_bg = ctx.paths.clone();
        let target_key_bg = bundle.app.canonical_id.clone();
        let fp_app_id_bg = flatpak_info.as_ref().map(|(_, id)| id.clone());
        let sw_weak = pin_switch.downgrade();
        let guard_c = Rc::clone(&pin_guard);
        let is_installed = bundle.is_installed;

        ctx.spawn_bg(
            async move {
                tokio::task::spawn_blocking(move || {
                    let Ok(db) = StateDb::open(&paths_bg) else {
                        return (false, None::<String>);
                    };
                    let has_pin = db
                        .get_user_pin("app", &target_key_bg, "pin_version")
                        .ok()
                        .flatten()
                        .is_some();
                    let mask_commit = fp_app_id_bg.and_then(|id| {
                        db.get_auto_mask("flatpak", &id)
                            .ok()
                            .flatten()
                            .map(|m| m.pinned_commit)
                    });
                    (has_pin || mask_commit.is_some(), mask_commit)
                })
                .await
                .unwrap_or((false, None))
            },
            move |(is_pinned, mask_commit)| {
                let Some(sw) = sw_weak.upgrade() else {
                    return;
                };
                guard_c.set(true);
                sw.set_active(is_pinned);
                guard_c.set(false);
                sw.set_sensitive(is_installed);
                if let Some(commit) = mask_commit {
                    let short: String = commit.chars().take(12).collect();
                    sw.set_subtitle(&format!(
                        "Auto-masked at commit {short} (toggle off to allow updates again)."
                    ));
                }
            },
        );
    }

    // Wire Pin Current Version switch off-thread with Flatpak mask + revert-on-failure
    {
        let ctx_p = Rc::clone(ctx);
        let target_key = bundle.app.canonical_id.clone();
        let pinned_val = evr.to_string();
        let guard_c = Rc::clone(&pin_guard);
        let fp_info = flatpak_info.clone();

        pin_switch.connect_active_notify(move |sw| {
            if guard_c.get() {
                return;
            }
            let want_pinned = sw.is_active();
            let prev_pinned = !want_pinned;
            sw.set_sensitive(false);

            let sw_weak = sw.downgrade();
            let ctx_weak = Rc::downgrade(&ctx_p);
            let guard_cb = Rc::clone(&guard_c);
            let paths_bg = ctx_p.paths.clone();
            let key_bg = target_key.clone();
            let val_bg = pinned_val.clone();
            let fp_bg = fp_info.clone();
            let has_fp = fp_info.is_some();
            let sudo_bg = ctx_p.sudo();

            ctx_p.spawn_bg(
                async move {
                    if let Some((scope, ref fp_id)) = fp_bg {
                        let fp = FlatpakBackend::new();
                        if let Err(e) = fp.set_mask(scope, fp_id, want_pinned).await {
                            let err_str = e.to_string();
                            if scope == InstallScope::System
                                && crate::sudo_askpass::is_polkit_auth_error(&err_str)
                            {
                                let mut args = vec!["mask", "--system"];
                                if !want_pinned {
                                    args.push("--remove");
                                }
                                args.push(fp_id.as_str());
                                sudo_bg
                                    .run_capture("flatpak", &args)
                                    .await
                                    .map_err(|se| format!("Flatpak mask update failed: {se}"))?;
                            } else {
                                return Err(format!("Flatpak mask update failed: {err_str}"));
                            }
                        }
                    }
                    let fp_id_db = fp_bg.map(|(_, id)| id);
                    tokio::task::spawn_blocking(move || {
                        let db = StateDb::open(&paths_bg)
                            .map_err(|e| format!("Could not open state.db: {e}"))?;
                        if want_pinned {
                            let rec = UserPinRecord {
                                pin_id: 0,
                                target_kind: "app".to_string(),
                                target_key: key_bg,
                                pref_kind: "pin_version".to_string(),
                                pref_value: val_bg,
                                reason: "Pinned in Boreal".to_string(),
                                created_at: jiff::Timestamp::now().as_second(),
                                expires_at: None,
                            };
                            db.upsert_user_pin(&rec)
                                .map_err(|e| format!("Failed saving pin in state.db: {e}"))?;
                        } else {
                            db.remove_user_pin("app", &key_bg, "pin_version")
                                .map_err(|e| format!("Failed removing pin from state.db: {e}"))?;
                            if let Some(id) = fp_id_db {
                                let _ = db.remove_auto_mask("flatpak", &id);
                            }
                        }
                        Ok::<(), String>(())
                    })
                    .await
                    .map_err(|e| format!("Pin task failed: {e}"))?
                },
                move |res| {
                    let sw_opt = sw_weak.upgrade();
                    if let Some(ref sw_live) = sw_opt {
                        sw_live.set_sensitive(true);
                    }
                    let Some(ctx) = ctx_weak.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(()) => {
                            if want_pinned {
                                ctx.toast(if has_fp {
                                    "Version pinned and Flatpak update mask applied"
                                } else {
                                    "Version pinned in state.db"
                                });
                            } else {
                                ctx.toast(if has_fp {
                                    "Version unpinned and Flatpak update mask removed"
                                } else {
                                    "Version unpinned"
                                });
                            }
                        }
                        Err(err) => {
                            if let Some(sw_live) = sw_opt {
                                guard_cb.set(true);
                                sw_live.set_active(prev_pinned);
                                guard_cb.set(false);
                            }
                            ctx.toast(&err);
                        }
                    }
                },
            );
        });
    }

    // Flatpak Commit History & Rollback
    if let Some(pkg) = bundle
        .primary_pkg
        .as_ref()
        .filter(|p| p.source_kind == SourceKind::Flatpak)
    {
        let hist_group = plain_pref_group(
            "OSTree Commit History & Rollback",
            Some(
                "Rollback automatically applies a Flatpak update mask and records an auto-mask in state.db so future updates won't overwrite your pinned commit.",
            ),
        );
        let load_row = plain_action_row(
            "Fetch Remote Commit Log",
            Some(&format!("Remote: {} · Ref: {}", pkg.origin, pkg.pkg_name)),
        );
        let load_btn = gtk4::Button::builder()
            .label("Load Commits")
            .valign(gtk4::Align::Center)
            .tooltip_text("Query remote OSTree commit history via flatpak remote-info --log")
            .build();
        row_icon(&load_row, "boreal-history-symbolic");
        load_row.add_suffix(&load_btn);
        hist_group.add(&load_row);
        col.append(&hist_group);

        let commits_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .build();
        col.append(&commits_box);

        let ctx_c = Rc::clone(ctx);
        let pkg_c = pkg.clone();
        let canonical_id = bundle.app.canonical_id.clone();
        let is_installed = bundle.is_installed;
        let current_evr = evr.to_string();

        load_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            clear_box(&commits_box);
            commits_box.append(&build_inline_spinner("Fetching OSTree commit log…"));

            let ctx_weak = Rc::downgrade(&ctx_c);
            let box_weak = commits_box.downgrade();
            let btn_weak = btn.downgrade();
            let scope = pkg_c.scope;
            let origin = pkg_c.origin.clone();
            let app_ref = if pkg_c.ref_string.is_empty() {
                pkg_c.pkg_name.clone()
            } else {
                pkg_c.ref_string.clone()
            };
            let app_id_mask = pkg_c.pkg_name.clone();
            let origin_ui = pkg_c.origin.clone();
            let cid_ui = canonical_id.clone();
            let blocked_ver_ui = current_evr.clone();
            let ref_for_rb = app_ref.clone();

            ctx_c.spawn_bg(
                async move {
                    let fp = FlatpakBackend::new();
                    fp.list_commit_log(scope, &origin, &app_ref)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(cbox)) = (ctx_weak.upgrade(), box_weak.upgrade()) else {
                        return;
                    };
                    clear_box(&cbox);

                    match res {
                        Ok(commits) if !commits.is_empty() => {
                            let g = plain_pref_group("", None);
                            for c in commits.into_iter().take(8) {
                                let short: String = c.commit.chars().take(12).collect();
                                let title = if c.subject.is_empty() {
                                    format!("Commit {short}")
                                } else {
                                    c.subject.clone()
                                };
                                let r = plain_action_row(
                                    &title,
                                    Some(&format!("{} · {short}", c.date)),
                                );
                                row_icon(&r, "boreal-rollback-symbolic");
                                let rb_btn = gtk4::Button::builder()
                                    .label("Rollback & Pin")
                                    .valign(gtk4::Align::Center)
                                    .sensitive(is_installed)
                                    .tooltip_text(if is_installed {
                                        "Downgrade to this OSTree commit and apply a Flatpak update mask"
                                    } else {
                                        "Install this Flatpak first to roll back commits"
                                    })
                                    .build();
                                rb_btn.update_property(&[gtk4::accessible::Property::Label(
                                    &format!("Rollback and pin commit {short}"),
                                )]);

                                let ctx_rb = Rc::clone(&ctx);
                                let commit_full = c.commit.clone();
                                let orig = origin_ui.clone();
                                let id_m = app_id_mask.clone();
                                let ref_rb = ref_for_rb.clone();
                                let cid_rb = cid_ui.clone();
                                let blocked_v = blocked_ver_ui.clone();

                                rb_btn.connect_clicked(move |btn_rb| {
                                    btn_rb.set_sensitive(false);
                                    let btn_rb_weak = btn_rb.downgrade();
                                    let short_c: String = commit_full.chars().take(12).collect();
                                    let job = ctx_rb.start_activity(
                                        format!("Rollback & Pin {id_m} to {short_c}"),
                                        "flatpak",
                                    );
                                    let cw = Rc::downgrade(&ctx_rb);
                                    let orig_bg = orig.clone();
                                    let id_bg = id_m.clone();
                                    let ref_bg = ref_rb.clone();
                                    let ch_bg = commit_full.clone();
                                    let paths_bg = ctx_rb.paths.clone();
                                    let cid_bg = cid_rb.clone();
                                    let blocked_bg = blocked_v.clone();
                                    let sudo_rb = ctx_rb.sudo();

                                    ctx_rb.spawn_bg(
                                        async move {
                                            let fp = FlatpakBackend::new();
                                            if let Err(e) = fp
                                                .rollback_commit(scope, &orig_bg, &ref_bg, &ch_bg)
                                                .await
                                            {
                                                let err_str = e.to_string();
                                                if scope == InstallScope::System
                                                    && crate::sudo_askpass::is_polkit_auth_error(
                                                        &err_str,
                                                    )
                                                {
                                                    let commit_arg = format!("--commit={ch_bg}");
                                                    sudo_rb
                                                        .run_capture(
                                                            "flatpak",
                                                            &[
                                                                "update",
                                                                "--system",
                                                                "-y",
                                                                "--noninteractive",
                                                                &commit_arg,
                                                                &ref_bg,
                                                            ],
                                                        )
                                                        .await
                                                        .map_err(|se| {
                                                            format!("Rollback failed: {se}")
                                                        })?;
                                                } else {
                                                    return Err(format!(
                                                        "Rollback failed: {err_str}"
                                                    ));
                                                }
                                            }
                                            if let Err(e) = fp.set_mask(scope, &id_bg, true).await {
                                                let err_str = e.to_string();
                                                if scope == InstallScope::System
                                                    && crate::sudo_askpass::is_polkit_auth_error(
                                                        &err_str,
                                                    )
                                                {
                                                    sudo_rb
                                                        .run_capture(
                                                            "flatpak",
                                                            &["mask", "--system", &id_bg],
                                                        )
                                                        .await
                                                        .map_err(|se| {
                                                            format!(
                                                                "Rolled back, but Flatpak mask failed: {se}"
                                                            )
                                                        })?;
                                                } else {
                                                    return Err(format!(
                                                        "Rolled back, but Flatpak mask failed: {err_str}"
                                                    ));
                                                }
                                            }
                                            let id_db = id_bg.clone();
                                            let ch_db = ch_bg.clone();
                                            tokio::task::spawn_blocking(move || {
                                                let db = StateDb::open(&paths_bg)?;
                                                let now = jiff::Timestamp::now().as_second();
                                                db.upsert_auto_mask(&AutoMaskRecord {
                                                    id: 0,
                                                    backend_id: "flatpak".to_string(),
                                                    app_id: id_db,
                                                    pinned_commit: ch_db.clone(),
                                                    blocked_version: blocked_bg,
                                                    created_at: now,
                                                })?;
                                                db.upsert_user_pin(&UserPinRecord {
                                                    pin_id: 0,
                                                    target_kind: "app".to_string(),
                                                    target_key: cid_bg,
                                                    pref_kind: "pin_version".to_string(),
                                                    pref_value: ch_db.chars().take(12).collect(),
                                                    reason: "Auto-masked after OSTree commit rollback"
                                                        .to_string(),
                                                    created_at: now,
                                                    expires_at: None,
                                                })?;
                                                Ok::<(), anyhow::Error>(())
                                            })
                                            .await
                                            .map_err(|e| format!("Auto-mask task failed: {e}"))?
                                            .map_err(|e| {
                                                format!(
                                                    "Rolled back and masked, but state.db auto-mask failed: {e}"
                                                )
                                            })?;
                                            Ok::<String, String>(short_c)
                                        },
                                        move |out| {
                                            if let Some(b) = btn_rb_weak.upgrade() {
                                                b.set_sensitive(true);
                                            }
                                            if let Some(ctx) = cw.upgrade() {
                                                match out {
                                                    Ok(short_c) => {
                                                        ctx.finish_activity(
                                                            job,
                                                            true,
                                                            &format!(
                                                                "Rolled back & masked at {short_c}"
                                                            ),
                                                        );
                                                        ctx.toast(&format!(
                                                            "Rolled back and pinned commit {short_c}"
                                                        ));
                                                        ctx.notify_tx_finished();
                                                    }
                                                    Err(err) => {
                                                        ctx.finish_activity(job, false, &err);
                                                        ctx.toast(&err);
                                                    }
                                                }
                                            }
                                        },
                                    );
                                });
                                r.add_suffix(&rb_btn);
                                g.add(&r);
                            }
                            cbox.append(&g);
                        }
                        Ok(_) => {
                            cbox.append(&jx_empty_state(
                                "boreal-history-symbolic",
                                "No Historical Commits Returned",
                                "Fedora OCI remotes garbage-collect older tags. Migrate to Flathub from Compare Sources for full OSTree rollback history.",
                                None,
                            ));
                        }
                        Err(err) => {
                            cbox.append(&jx_alert(
                                "warning",
                                "boreal-warning-symbolic",
                                "Commit Log Unavailable",
                                Some(&err),
                            ));
                        }
                    }
                },
            );
        });
    }

    col
}

struct DiscoveredAddon {
    canonical_id: String,
    display_name: String,
    summary: String,
    installed: bool,
    installable_pkg: Option<PackageRecord>,
}

/// Tab 5: Add-ons & Plugins (async catalog scan + activatable detail navigation & Install button).
fn build_tab_addons(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    body.append(&build_inline_spinner(
        "Scanning catalog for matching add-ons and extensions…",
    ));
    col.append(&body);

    let paths_bg = ctx.paths.clone();
    let app_cid = bundle.app.canonical_id.clone();
    let app_name = bundle.app.display_name.clone();
    let ctx_weak = Rc::downgrade(ctx);
    let body_weak = body.downgrade();

    ctx.spawn_bg(
        async move {
            tokio::task::spawn_blocking(move || {
                let Ok(db) = CatalogDb::open_current(&paths_bg) else {
                    return Vec::new();
                };
                let prefix = format!("{app_cid}.");
                let engine = SearchEngine::new();
                let filters = SearchFilters {
                    limit: 30,
                    ..Default::default()
                };
                let Ok(hits) = engine.search(&db, &app_name, &filters) else {
                    return Vec::new();
                };

                let mut seen = HashSet::new();
                let mut addons = Vec::new();
                for hit in hits {
                    if hit.canonical_id == app_cid || !seen.insert(hit.canonical_id.clone()) {
                        continue;
                    }
                    if hit.app_kind == AppKind::Addon
                        || hit.app_kind == AppKind::ShellExtension
                        || hit.canonical_id.starts_with(&prefix)
                    {
                        let installable_pkg = db
                            .get_packages_for_app(hit.app_id)
                            .ok()
                            .and_then(|pkgs| pkgs.into_iter().next());
                        addons.push(DiscoveredAddon {
                            canonical_id: hit.canonical_id,
                            display_name: hit.display_name,
                            summary: hit.summary,
                            installed: hit.installed_mask != 0,
                            installable_pkg,
                        });
                    }
                }
                addons
            })
            .await
            .unwrap_or_default()
        },
        move |addons| {
            let (Some(ctx), Some(container)) = (ctx_weak.upgrade(), body_weak.upgrade()) else {
                return;
            };
            clear_box(&container);

            if addons.is_empty() {
                container.append(&jx_empty_state(
                    "boreal-addon-symbolic",
                    "No Separate Add-ons Found",
                    "Shared Flatpak VA-API, FFmpeg, and OpenH264 runtime extensions are automatically managed alongside your runtime.",
                    None,
                ));
                return;
            }

            let group = plain_pref_group(
                "Extensions, Codecs & Plugins",
                Some("Select an add-on to open its full detail page, or install directly."),
            );

            for addon in addons {
                let row = plain_action_row(&addon.display_name, Some(&addon.summary));
                row_icon(&row, "boreal-addon-symbolic");
                row.set_activatable(true);
                row.set_tooltip_text(Some(&format!("Open details for {}", addon.display_name)));
                row.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "Open details for add-on {}",
                    addon.display_name
                ))]);

                if addon.installed {
                    row.add_suffix(&build_pill("Installed", "pill-safe", None));
                } else if let Some(pkg) = addon.installable_pkg {
                    let inst_btn = gtk4::Button::builder()
                        .label("Install")
                        .valign(gtk4::Align::Center)
                        .tooltip_text(format!("Install {}", addon.display_name))
                        .build();
                    inst_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                        "Install add-on {}",
                        addon.display_name
                    ))]);
                    let ctx_i = Rc::clone(&ctx);
                    let name_i = addon.display_name.clone();
                    inst_btn.connect_clicked(move |_| {
                        install_single_package(&ctx_i, &name_i, &pkg);
                    });
                    row.add_suffix(&inst_btn);
                } else {
                    row.add_suffix(&build_pill("Available", "pill-muted", None));
                }

                row.add_suffix(
                    &gtk4::Image::builder()
                        .icon_name("boreal-chevron-right-symbolic")
                        .valign(gtk4::Align::Center)
                        .css_classes(["dim-label"])
                        .build(),
                );

                let ctx_nav = Rc::clone(&ctx);
                let cid_nav = addon.canonical_id.clone();
                row.connect_activated(move |_| open_app_detail(&ctx_nav, &cid_nav));
                group.add(&row);
            }

            container.append(&group);
        },
    );

    col
}

/// Launch an installed GUI application asynchronously via `tokio::process::Command`,
/// passing explicit Flatpak scope & branch, checking for immediate launch failure,
/// and reaping the child process cleanly (zero zombies, zero main-thread blocking).
fn launch_app(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>, on_dgpu: bool) {
    if is_cli_only(bundle.app.app_kind) {
        ctx.toast("This is a command-line tool — run it from your terminal.");
        return;
    }

    let is_flatpak = bundle
        .primary_pkg
        .as_ref()
        .is_some_and(|p| p.source_kind == SourceKind::Flatpak);
    let appimage_bin = bundle
        .primary_pkg
        .as_ref()
        .filter(|p| p.source_kind == SourceKind::AppImage && Path::new(&p.ref_string).is_file())
        .map(|p| p.ref_string.clone());

    let (program, args): (String, Vec<String>) = if let Some(ai_bin) = appimage_bin {
        if on_dgpu {
            (
                "switcherooctl".to_string(),
                vec!["launch".to_string(), ai_bin],
            )
        } else {
            (ai_bin, Vec::new())
        }
    } else if is_flatpak {
        let fp_args = if let Some(ref pkg) = bundle.primary_pkg {
            flatpak_launch_args(pkg)
        } else {
            vec![
                "run".to_string(),
                "--system".to_string(),
                bundle.app.canonical_id.clone(),
            ]
        };
        if on_dgpu {
            let mut full = vec!["launch".to_string(), "flatpak".to_string()];
            full.extend(fp_args);
            ("switcherooctl".to_string(), full)
        } else {
            ("flatpak".to_string(), fp_args)
        }
    } else {
        let desktop = bundle
            .app
            .desktop_id
            .clone()
            .unwrap_or_else(|| bundle.app.canonical_id.clone());
        if on_dgpu {
            (
                "switcherooctl".to_string(),
                vec!["launch".to_string(), "gtk-launch".to_string(), desktop],
            )
        } else {
            ("gtk-launch".to_string(), vec![desktop])
        }
    };

    let display_name = bundle.app.display_name.clone();
    let ctx_weak = Rc::downgrade(ctx);

    ctx.spawn_bg(
        async move { spawn_and_verify_detached(&program, &args).await },
        move |res| {
            let Some(ctx) = ctx_weak.upgrade() else {
                return;
            };
            match res {
                Ok(()) => ctx.toast(&format!(
                    "Launched {display_name}{}",
                    if on_dgpu { " on dGPU" } else { "" }
                )),
                Err(err) => ctx.toast(&format!("Launch failed: {err}")),
            }
        },
    );
}

fn open_config_dir_async(ctx: &Rc<AppContext>, path: PathBuf) {
    let ctx_weak = Rc::downgrade(ctx);
    let display_path = path.display().to_string();

    ctx.spawn_bg(
        async move {
            let exists = tokio::task::spawn_blocking(move || path.is_dir())
                .await
                .unwrap_or(false);
            if !exists {
                return Err(format!(
                    "No configuration folder exists yet at {display_path} (launch the app once first)."
                ));
            }
            spawn_and_verify_detached("xdg-open", std::slice::from_ref(&display_path)).await?;
            Ok(display_path)
        },
        move |res| {
            let Some(ctx) = ctx_weak.upgrade() else {
                return;
            };
            match res {
                Ok(p) => ctx.toast(&format!("Opened {p}")),
                Err(err) => ctx.toast(&err),
            }
        },
    );
}

/// Spawn a detached desktop command asynchronously via `tokio::process::Command`, wait briefly
/// for immediate startup errors (non-zero exit), and spawn a Tokio reaper task so the child
/// never becomes a zombie when it eventually exits.
async fn spawn_and_verify_detached(program: &str, args: &[String]) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("unable to start '{program}': {e}"))?;

    let mut stderr_opt = child.stderr.take();
    let early_exit = tokio::select! {
        status_res = child.wait() => Some(status_res),
        _ = tokio::time::sleep(Duration::from_millis(350)) => None,
    };

    if let Some(status_res) = early_exit {
        match status_res {
            Ok(st) if st.success() => Ok(()),
            Ok(st) => {
                let mut err_buf = String::new();
                if let Some(ref mut s) = stderr_opt {
                    let _ = tokio::io::AsyncReadExt::read_to_string(s, &mut err_buf).await;
                }
                let detail = err_buf
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                if detail.is_empty() {
                    Err(format!("'{program}' exited with {st}"))
                } else {
                    Err(detail.to_string())
                }
            }
            Err(e) => Err(format!("failed monitoring '{program}': {e}")),
        }
    } else {
        // Still running after 350ms: drop stderr pipe and reap cleanly on Tokio runtime on exit.
        drop(stderr_opt);
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(())
    }
}

fn launch_safe_url(ctx: &Rc<AppContext>, url: &str) {
    if !is_safe_web_url(url) {
        ctx.toast("Blocked non-HTTP(S) link for safety");
        return;
    }
    confirm_open_external_url(ctx, url);
}

fn looks_like_flatpak_app_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && !trimmed.contains(':')
        && !trimmed.contains('/')
        && trimmed.split('.').count() >= 3
}

fn build_fallback_install_package(bundle: &DetailBundle) -> PackageRecord {
    let raw_id = bundle.app.canonical_id.trim();
    if let Some(formula) = raw_id
        .strip_prefix("homebrew:")
        .or_else(|| raw_id.strip_prefix("brew:"))
    {
        return PackageRecord {
            package_id: 0,
            app_id: bundle.app.app_id,
            source_kind: SourceKind::Homebrew,
            origin: "homebrew".to_string(),
            pkg_name: formula.to_string(),
            pkg_name_norm: formula.to_ascii_lowercase(),
            arch: std::env::consts::ARCH.to_string(),
            scope: InstallScope::User,
            branch: String::new(),
            ref_string: formula.to_string(),
            is_installed: false,
            installed_evr: None,
            available_evr: None,
            has_update: false,
            install_reason: "user".to_string(),
            download_bytes: 0,
            install_bytes: 0,
            license_spdx: None,
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        };
    }

    let is_fp = !is_cli_only(bundle.app.app_kind)
        && bundle.cli_overlay_match.is_none()
        && looks_like_flatpak_app_id(raw_id);
    if is_fp {
        PackageRecord {
            package_id: 0,
            app_id: bundle.app.app_id,
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            pkg_name: raw_id.to_string(),
            pkg_name_norm: raw_id.to_ascii_lowercase(),
            arch: std::env::consts::ARCH.to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: raw_id.to_string(),
            is_installed: false,
            installed_evr: None,
            available_evr: None,
            has_update: false,
            install_reason: "user".to_string(),
            download_bytes: 0,
            install_bytes: 0,
            license_spdx: None,
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        }
    } else {
        let rpm_name = bundle
            .cli_overlay_match
            .as_ref()
            .map(|c| c.rpm.clone())
            .unwrap_or_else(|| {
                raw_id
                    .strip_prefix("cli:")
                    .or_else(|| raw_id.strip_prefix("rpm:"))
                    .unwrap_or(raw_id)
                    .to_string()
            });
        PackageRecord {
            package_id: 0,
            app_id: bundle.app.app_id,
            source_kind: SourceKind::Rpm,
            origin: "fedora".to_string(),
            pkg_name: rpm_name.clone(),
            pkg_name_norm: rpm_name.to_ascii_lowercase(),
            arch: std::env::consts::ARCH.to_string(),
            scope: InstallScope::System,
            branch: String::new(),
            ref_string: rpm_name,
            is_installed: false,
            installed_evr: None,
            available_evr: None,
            has_update: false,
            install_reason: "user".to_string(),
            download_bytes: 0,
            install_bytes: 0,
            license_spdx: None,
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        }
    }
}

fn trigger_install_app(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    if let Some(ref pkg) = bundle.primary_pkg {
        install_single_package(ctx, &bundle.app.display_name, pkg);
    } else {
        let pkg = build_fallback_install_package(bundle);
        install_single_package(ctx, &bundle.app.display_name, &pkg);
    }
}

fn install_single_package(ctx: &Rc<AppContext>, display_name: &str, pkg: &PackageRecord) {
    let ver = pkg
        .available_evr
        .as_deref()
        .or(pkg.installed_evr.as_deref())
        .unwrap_or("latest");
    let dl = pkg.download_bytes.max(0) as u64;
    let inst = pkg.install_bytes.max(0);

    let (action, supports_recommends) = match pkg.source_kind {
        SourceKind::Flatpak => {
            let target = if pkg.ref_string.is_empty() {
                pkg.pkg_name.clone()
            } else {
                pkg.ref_string.clone()
            };
            (
                TxActionKind::FlatpakInstall {
                    display_name: display_name.to_string(),
                    origin: pkg.origin.clone(),
                    target,
                    scope: pkg.scope,
                },
                false,
            )
        }
        SourceKind::Homebrew => (
            TxActionKind::HomebrewInstall {
                display_name: display_name.to_string(),
                formula: pkg.pkg_name.clone(),
            },
            false,
        ),
        _ => (
            TxActionKind::RpmInstall {
                targets: vec![pkg.pkg_name.clone()],
                allow_replace: false,
            },
            true,
        ),
    };

    let spec = TxPreviewSpec {
        title: format!("Install {display_name}"),
        subtitle: format!(
            "Review package deltas, disk footprint, and equivalent CLI command before installing from {}.",
            pkg.origin
        ),
        action,
        items: vec![TxDiffItem {
            section: TxDiffSection::Installing,
            name: format!("{} ({})", pkg.pkg_name, pkg.arch),
            detail: format!("{ver} · {} ({})", pkg.origin, pkg.source_kind.as_str()),
            download_bytes: dl,
            disk_delta_bytes: inst,
        }],
        total_download_bytes: dl,
        net_disk_delta_bytes: inst,
        supports_recommends_toggle: supports_recommends,
        initial_include_recommends: true,
        primary_button_label: "Install Now".to_string(),
        destructive: false,
    };

    open_tx_dialog(ctx, spec);
}

// ==================== Pure Helpers & UI Utilities ====================

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn build_inline_spinner(label: &str) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(4)
        .margin_bottom(4)
        .build();
    let spinner = gtk4::Spinner::builder()
        .spinning(true)
        .width_request(16)
        .height_request(16)
        .valign(gtk4::Align::Center)
        .build();
    row.append(&spinner);
    row.append(
        &gtk4::Label::builder()
            .label(label)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    row
}

fn make_wrapping_flow(col_spacing: u32, row_spacing: u32) -> gtk4::FlowBox {
    gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(12)
        .column_spacing(col_spacing)
        .row_spacing(row_spacing)
        .build()
}

fn append_flow_item(flow: &gtk4::FlowBox, widget: &impl IsA<gtk4::Widget>) {
    let child = gtk4::FlowBoxChild::builder()
        .child(widget)
        .focusable(false)
        .build();
    flow.append(&child);
}

fn is_cli_only(kind: AppKind) -> bool {
    matches!(
        kind,
        AppKind::CliCurated | AppKind::CliTool | AppKind::Console
    )
}

fn is_safe_web_url(raw: &str) -> bool {
    let s = raw.trim();
    let rest = if let Some(r) = s.strip_prefix("https://") {
        r
    } else if let Some(r) = s.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    !rest.is_empty()
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && !rest.starts_with('/')
}

fn flatpak_launch_args(pkg: &PackageRecord) -> Vec<String> {
    let mut args = vec![
        "run".to_string(),
        if pkg.scope == InstallScope::User {
            "--user".to_string()
        } else {
            "--system".to_string()
        },
    ];
    let branch = pkg.branch.trim();
    if !branch.is_empty() {
        args.push(format!("--branch={branch}"));
    }
    args.push(pkg.pkg_name.clone());
    args
}

fn build_x11_override_diff(active: bool, base_has_x11: bool) -> PermissionOverrideDiff {
    let mut d = PermissionOverrideDiff::default();
    if active {
        d.sockets_add.push("fallback-x11".to_string());
        if base_has_x11 {
            d.sockets_add.push("x11".to_string());
        }
    } else {
        d.sockets_remove.push("fallback-x11".to_string());
        d.sockets_remove.push("x11".to_string());
    }
    d
}

fn format_effective_context(eff: &EffectivePermissions) -> String {
    let s = &eff.effective;
    let join_set = |set: &std::collections::BTreeSet<String>| -> String {
        if set.is_empty() {
            "(none)".to_string()
        } else {
            set.iter().cloned().collect::<Vec<_>>().join(";")
        }
    };
    let mut lines = vec![
        format!(
            "scope={} · user_override={} · system_override={}",
            eff.scope.as_str(),
            eff.has_user_override,
            eff.has_system_override
        ),
        format!("filesystems={}", join_set(&s.filesystems)),
        format!("sockets={}", join_set(&s.sockets)),
        format!("devices={}", join_set(&s.devices)),
        format!("shared={}", join_set(&s.shared)),
    ];
    if !s.features.is_empty() {
        lines.push(format!("features={}", join_set(&s.features)));
    }
    if !s.environment.is_empty() {
        let envs: Vec<String> = s
            .environment
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        lines.push(format!("environment={}", envs.join(";")));
    }
    lines.join("\n")
}

fn format_portal_display_name(target: &str) -> String {
    let short = target
        .strip_prefix("org.freedesktop.portal.")
        .unwrap_or(target);
    match short.to_ascii_lowercase().as_str() {
        "filechooser" | "file_chooser" | "documents" => "File Chooser Portal".to_string(),
        "screencast" | "screen_cast" => "PipeWire Screen Cast Portal".to_string(),
        "camera" => "Camera Portal".to_string(),
        "notification" | "notifications" => "Notification Portal".to_string(),
        "background" => "Background Portal".to_string(),
        "location" => "Location Portal".to_string(),
        "print" => "Print Portal".to_string(),
        "desktop" => "XDG Desktop Portal".to_string(),
        _ => format!("Portal: {short}"),
    }
}

fn honest_source_confinement_label(
    pkg: &PackageRecord,
    primary_pkg: Option<&PackageRecord>,
    primary_static_perms: &[PermissionEntry],
) -> &'static str {
    if pkg.source_kind != SourceKind::Flatpak {
        return classify_confinement(pkg.source_kind, &[], &[]).0.label();
    }
    let same_as_primary = primary_pkg.is_some_and(|p| {
        p.source_kind == SourceKind::Flatpak
            && p.pkg_name == pkg.pkg_name
            && p.origin.eq_ignore_ascii_case(&pkg.origin)
            && p.scope == pkg.scope
    });
    if same_as_primary && !primary_static_perms.is_empty() {
        classify_confinement(SourceKind::Flatpak, primary_static_perms, &[])
            .0
            .label()
    } else {
        "Flatpak Sandbox"
    }
}

/// Compute 100-column proportional integer spans for non-zero storage segments.
/// Zero-byte segments are excluded completely; every non-zero segment gets at least 1 column,
/// and the returned spans sum to exactly 100 when at least one segment is non-zero.
fn compute_storage_segment_spans(segments: &[(&'static str, u64)]) -> Vec<(&'static str, i32)> {
    let non_zero: Vec<(&'static str, u64)> =
        segments.iter().copied().filter(|(_, b)| *b > 0).collect();
    if non_zero.is_empty() {
        return Vec::new();
    }
    let total: u128 = non_zero.iter().map(|(_, b)| *b as u128).sum();
    if total == 0 {
        return Vec::new();
    }

    let mut spans: Vec<(&'static str, i32, f64)> = non_zero
        .iter()
        .map(|(css, b)| {
            let exact = (*b as f64 / total as f64) * 100.0;
            let floored = (exact.floor() as i32).max(1);
            let frac = exact - floored as f64;
            (*css, floored, frac)
        })
        .collect();

    let mut sum: i32 = spans.iter().map(|(_, s, _)| *s).sum();

    // Adjust to sum == 100 using largest fractional remainders (or trimming largest segments).
    while sum < 100 {
        if let Some(best) = spans
            .iter_mut()
            .max_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal))
        {
            best.1 += 1;
            best.2 = -1.0;
            sum += 1;
        } else {
            break;
        }
    }
    while sum > 100 {
        if let Some(largest) = spans
            .iter_mut()
            .filter(|(_, s, _)| *s > 1)
            .max_by_key(|x| x.1)
        {
            largest.1 -= 1;
            sum -= 1;
        } else {
            break;
        }
    }

    spans.into_iter().map(|(css, s, _)| (css, s)).collect()
}

fn detect_hybrid_dgpu_available(gpu_decision: &GpuRenderDecision) -> bool {
    if !executable_in_path("switcherooctl") {
        return false;
    }
    matches!(gpu_decision, GpuRenderDecision::ForceGlNoVulkan { .. })
        || probe_system_drm_cards().len() > 1
}

fn executable_in_path(name: &str) -> bool {
    let Some(path_env) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_env).any(|dir| dir.join(name).is_file())
}

fn app_config_dir(canonical_id: &str, pkg: Option<&PackageRecord>) -> PathBuf {
    if let Some(p) = pkg
        && p.source_kind == SourceKind::Flatpak
    {
        let flatpak_id = if p.pkg_name.trim().is_empty() {
            canonical_id
        } else {
            p.pkg_name.as_str()
        };
        return FlatpakBackend::new().paths().var_app_dir.join(flatpak_id);
    }

    let base_config = directories::BaseDirs::new()
        .map(|b| b.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    if let Some(p) = pkg
        && !p.pkg_name.trim().is_empty()
    {
        return base_config.join(p.pkg_name.trim());
    }
    base_config
}

/// Render a path with the current user's home directory abbreviated to `~`, so personal
/// usernames never appear in the UI or screenshots.
fn display_config_dir(path: &Path) -> String {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()));
    display_config_dir_for_home(path, home.as_deref())
}

fn display_config_dir_for_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home
        && let Ok(rel) = path.strip_prefix(home)
    {
        return if rel.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rel.display())
        };
    }
    path.display().to_string()
}

fn quick_dir_bytes(path: &Path) -> (u64, bool) {
    if !path.is_dir() {
        return (0, false);
    }
    let mut total = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = vec![(path.to_path_buf(), 0)];
    let mut steps = 0usize;
    let mut truncated = false;

    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            steps += 1;
            if steps > MAX_DIR_SCAN_ENTRIES {
                return (total, true);
            }
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                if meta.is_dir() {
                    if depth < MAX_DIR_SCAN_DEPTH {
                        stack.push((p, depth + 1));
                    } else {
                        truncated = true;
                    }
                } else if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    (total, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pkg(source_kind: SourceKind, origin: &str, pkg_name: &str) -> PackageRecord {
        PackageRecord {
            package_id: 1,
            app_id: 1,
            source_kind,
            origin: origin.to_string(),
            pkg_name: pkg_name.to_string(),
            pkg_name_norm: pkg_name.to_ascii_lowercase(),
            arch: "x86_64".to_string(),
            scope: InstallScope::User,
            branch: "stable".to_string(),
            ref_string: format!("app/{pkg_name}/x86_64/stable"),
            is_installed: true,
            installed_evr: Some("1.0".to_string()),
            available_evr: None,
            has_update: false,
            install_reason: "user".to_string(),
            download_bytes: 0,
            install_bytes: 1024,
            license_spdx: None,
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        }
    }

    #[test]
    fn cli_only_hides_gui_launch() {
        assert!(is_cli_only(AppKind::CliCurated));
        assert!(is_cli_only(AppKind::CliTool));
        assert!(is_cli_only(AppKind::Console));
        assert!(!is_cli_only(AppKind::Desktop));
        assert!(!is_cli_only(AppKind::Addon));
    }

    #[test]
    fn flatpak_launch_args_include_scope_and_branch() {
        let mut pkg = sample_pkg(SourceKind::Flatpak, "flathub", "org.mozilla.firefox");
        pkg.scope = InstallScope::User;
        pkg.branch = "beta".to_string();
        assert_eq!(
            flatpak_launch_args(&pkg),
            vec!["run", "--user", "--branch=beta", "org.mozilla.firefox"]
        );

        pkg.scope = InstallScope::System;
        pkg.branch = String::new();
        assert_eq!(
            flatpak_launch_args(&pkg),
            vec!["run", "--system", "org.mozilla.firefox"]
        );
    }

    #[test]
    fn x11_override_revokes_both_fallback_and_x11() {
        let off = build_x11_override_diff(false, false);
        assert!(off.sockets_remove.contains(&"fallback-x11".to_string()));
        assert!(off.sockets_remove.contains(&"x11".to_string()));
        assert!(off.sockets_add.is_empty());

        let on_fallback = build_x11_override_diff(true, false);
        assert_eq!(on_fallback.sockets_add, vec!["fallback-x11"]);
        assert!(on_fallback.sockets_remove.is_empty());

        let on_both = build_x11_override_diff(true, true);
        assert!(on_both.sockets_add.contains(&"fallback-x11".to_string()));
        assert!(on_both.sockets_add.contains(&"x11".to_string()));
    }

    #[test]
    fn storage_segment_spans_hide_zero_and_sum_to_100() {
        assert!(compute_storage_segment_spans(&[("seg-app", 0), ("seg-data", 0)]).is_empty());

        let single = compute_storage_segment_spans(&[("seg-app", 500), ("seg-data", 0)]);
        assert_eq!(single, vec![("seg-app", 100)]);

        let multi = compute_storage_segment_spans(&[
            ("seg-app", 750),
            ("seg-data", 200),
            ("seg-cache", 50),
            ("seg-runtime", 0),
        ]);
        assert_eq!(multi.len(), 3);
        assert_eq!(multi.iter().map(|(_, s)| *s).sum::<i32>(), 100);
        assert_eq!(multi[0], ("seg-app", 75));
        assert_eq!(multi[1], ("seg-data", 20));
        assert_eq!(multi[2], ("seg-cache", 5));

        // Tiny non-zero segment still gets at least 1 column while sum remains 100
        let skewed = compute_storage_segment_spans(&[("seg-app", 999_999), ("seg-cache", 1)]);
        assert_eq!(skewed, vec![("seg-app", 99), ("seg-cache", 1)]);
    }

    #[test]
    fn safe_web_url_rejects_non_http_and_control_chars() {
        assert!(is_safe_web_url("https://firefox.com"));
        assert!(is_safe_web_url("http://example.org/docs"));
        assert!(!is_safe_web_url("file:///etc/passwd"));
        assert!(!is_safe_web_url("javascript:alert(1)"));
        assert!(!is_safe_web_url("https://example.com/bad space"));
        assert!(!is_safe_web_url("https://"));
        assert!(!is_safe_web_url(""));
    }

    #[test]
    fn source_confinement_does_not_leak_primary_permissions() {
        let primary_fp = sample_pkg(SourceKind::Flatpak, "flathub", "org.mozilla.firefox");
        let rpm_pkg = sample_pkg(SourceKind::Rpm, "fedora", "firefox");
        let other_fp = sample_pkg(SourceKind::Flatpak, "fedora", "org.mozilla.firefox");

        let strict_perm = vec![PermissionEntry {
            perm_category: "socket".to_string(),
            perm_target: "wayland".to_string(),
            access_mode: "allow".to_string(),
            risk_tier: "low".to_string(),
            is_overridden: false,
            source: "static_manifest".to_string(),
        }];

        assert_eq!(
            honest_source_confinement_label(&rpm_pkg, Some(&primary_fp), &strict_perm),
            ConfinementTier::UnsandboxedHost.label()
        );
        assert_eq!(
            honest_source_confinement_label(&primary_fp, Some(&primary_fp), &strict_perm),
            ConfinementTier::StrictSandbox.label()
        );
        // Secondary Flatpak without its own loaded manifest should NOT copy primary's rating.
        assert_eq!(
            honest_source_confinement_label(&other_fp, Some(&primary_fp), &strict_perm),
            "Flatpak Sandbox"
        );
    }

    #[test]
    fn app_config_dir_uses_flatpak_pkg_name_over_canonical_id() {
        let fp = sample_pkg(SourceKind::Flatpak, "flathub", "org.mozilla.firefox");
        let dir = app_config_dir("firefox-canonical", Some(&fp));
        assert!(dir.ends_with("org.mozilla.firefox"));
    }

    #[test]
    fn display_config_dir_abbreviates_home_to_tilde() {
        let home = Path::new("/home/alice");
        assert_eq!(
            display_config_dir_for_home(Path::new("/home/alice/.config/firefox"), Some(home)),
            "~/.config/firefox"
        );
        assert_eq!(
            display_config_dir_for_home(
                Path::new("/home/alice/.var/app/org.mozilla.firefox"),
                Some(home)
            ),
            "~/.var/app/org.mozilla.firefox"
        );
        assert_eq!(
            display_config_dir_for_home(Path::new("/etc/boreal"), Some(home)),
            "/etc/boreal"
        );
    }

    #[test]
    fn quick_dir_bytes_respects_missing_and_counts_files() {
        let missing = PathBuf::from("/nonexistent/boreal-detail-test-dir");
        assert_eq!(quick_dir_bytes(&missing), (0, false));

        let tmp =
            std::env::temp_dir().join(format!("boreal-detail-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("sub")).expect("mkdir");
        std::fs::write(tmp.join("a.bin"), vec![0u8; 128]).expect("write a");
        std::fs::write(tmp.join("sub/b.bin"), vec![0u8; 256]).expect("write b");

        let (bytes, trunc) = quick_dir_bytes(&tmp);
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(bytes, 384);
        assert!(!trunc);
    }

    #[test]
    fn clean_display_version_strips_zero_rpm_epoch() {
        assert_eq!(clean_display_version("0:162.0-1.fc45"), "162.0-1.fc45");
        assert_eq!(clean_display_version("2:1.24.0-3.fc45"), "2:1.24.0-3.fc45");
        assert_eq!(clean_display_version("162.0"), "162.0");
    }

    #[test]
    fn looks_like_flatpak_app_id_rejects_cli_and_rpm_prefixes() {
        assert!(looks_like_flatpak_app_id("org.mozilla.firefox"));
        assert!(!looks_like_flatpak_app_id("cli:gh"));
        assert!(!looks_like_flatpak_app_id("rpm:htop"));
        assert!(!looks_like_flatpak_app_id("gh"));
        assert!(!looks_like_flatpak_app_id("appimage:obsidian"));
    }
}
