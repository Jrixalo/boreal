//! Unified App Detail Page + Source Comparison Switcher + 5-Tab Installed App Lifecycle Cockpit:
//! - Hero header with async icon, version, source badge, `[Compare N Sources ⇄]` dialog + 6-phase Migration
//! - Interactive 4-Pillar Trust & Fit Strip (Provenance, Capability Nutrition, Anti-Features, Desktop Fit)
//! - 5-Tab Lifecycle Cockpit:
//!   1. Overview
//!   2. Permissions (Live Flatseal parity via `FlatpakBackend::set_user_override` + Reset to Defaults)
//!   3. Storage & Data (Live Warehouse parity: footprint bar, CoW snapshots, Restore, 3-checkbox Zap dialog)
//!   4. Versions & Rollback (EVR/commit, Pin/Unpin via `StateDb::user_pins`, commit log + rollback)
//!   5. Add-ons & Plugins.

use crate::state::{
    AppContext, confinement_badge, format_bytes, format_timestamp_short, primary_source_badge,
    trust_tier_badge, wayland_badge,
};
use crate::views::fixit::{FixItCallbacks, FixItScenario, open_fixit_dialog};
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::{build_pill, load_app_icon_into, present_adw_dialog};
use boreal_backends::{FlatpakBackend, PermissionOverrideDiff};
use boreal_core::{
    AntiFeatureInput, AppKind, AppRecord, BinaryRecord, InstallScope, PackageRecord,
    PermissionEntry, ProvenanceInput, SourceKind, StateDb, TrustAssessment, TrustInput, TrustTier,
    UserPinRecord, WaylandFitInput, assess_trust, classify_confinement, classify_provenance,
};
use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

/// Push a Unified App Detail + 5-Tab Lifecycle Cockpit page onto `ctx.nav_view`.
pub fn open_app_detail(ctx: &Rc<AppContext>, canonical_id: &str) {
    let loaded = load_detail_bundle(ctx, canonical_id);
    let page_title = loaded.app.display_name.clone();
    let content = build_detail_content(ctx, loaded);

    let nav_page = adw::NavigationPage::builder()
        .title(&page_title)
        .tag(format!("detail:{canonical_id}"))
        .child(&content)
        .build();
    ctx.nav_view.push(&nav_page);
}

struct DetailBundle {
    app: AppRecord,
    packages: Vec<PackageRecord>,
    binaries: Vec<BinaryRecord>,
    permissions: Vec<PermissionEntry>,
    assessment: TrustAssessment,
    primary_pkg: Option<PackageRecord>,
    is_installed: bool,
}

fn load_detail_bundle(ctx: &Rc<AppContext>, canonical_id: &str) -> DetailBundle {
    let mut app_opt: Option<AppRecord> = None;
    let mut packages = Vec::new();
    let mut binaries = Vec::new();
    let mut permissions = Vec::new();
    let mut anti_features = Vec::new();

    if let Some(db) = ctx.catalog.borrow().as_ref()
        && let Ok(Some(app)) = db.get_app_by_canonical_id(canonical_id)
    {
        packages = db.get_packages_for_app(app.app_id).unwrap_or_default();
        binaries = db.get_binaries_for_app(app.app_id).unwrap_or_default();
        permissions = db.get_permissions_for_app(app.app_id).unwrap_or_default();
        anti_features = db.get_anti_features_for_app(app.app_id).unwrap_or_default();
        app_opt = Some(app);
    }

    // Live Flatpak disk check so installed Flatpaks open directly into the Lifecycle Cockpit
    // even before the user runs `boreal-sync`!
    let fp_backend = FlatpakBackend::new();
    let live_fp = fp_backend
        .list_installed_refs(false)
        .ok()
        .and_then(|refs| refs.into_iter().find(|r| r.app_id == canonical_id));

    if let Some(ref fp) = live_fp {
        if !packages.iter().any(|p| {
            p.source_kind == SourceKind::Flatpak && p.pkg_name == fp.app_id && p.is_installed
        }) {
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
        if permissions.is_empty()
            && let Ok(eff) = fp_backend.get_effective_permissions(&fp.app_id)
        {
            permissions = eff.entries;
        }
    }

    let app = app_opt.unwrap_or_else(|| build_fallback_app(ctx, canonical_id, live_fp.is_some()));
    let is_installed =
        app.installed_mask != 0 || live_fp.is_some() || packages.iter().any(|p| p.is_installed);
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

    let (portals, static_perms): (Vec<PermissionEntry>, Vec<PermissionEntry>) = permissions
        .iter()
        .cloned()
        .partition(|p| p.source == "portal_runtime" || p.perm_category == "portal");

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
        portals: &portals,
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
            ..Default::default()
        },
        has_root_install_scripts: matches!(
            source_kind,
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
        ),
    });

    DetailBundle {
        app,
        packages,
        binaries,
        permissions,
        assessment,
        primary_pkg,
        is_installed,
    }
}

fn build_fallback_app(ctx: &Rc<AppContext>, canonical_id: &str, installed: bool) -> AppRecord {
    // Check curated CLI overlay if `cli:<rpm>`
    if let Some(rpm_name) = canonical_id.strip_prefix("cli:")
        && let Some(cli) = ctx.cli_overlay().iter().find(|e| e.rpm == rpm_name)
    {
        return AppRecord {
            app_id: 0,
            canonical_id: canonical_id.to_string(),
            app_kind: AppKind::CliCurated,
            display_name: cli.name.clone(),
            name_norm: cli.name.to_ascii_lowercase(),
            name_en: cli.name.clone(),
            summary: cli.summary.clone(),
            summary_en: cli.summary.clone(),
            description_md: cli
                .example
                .clone()
                .map(|ex| format!("Example usage:\n`{ex}`")),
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

fn build_detail_content(ctx: &Rc<AppContext>, bundle: DetailBundle) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(20)
        .margin_end(20)
        .build();

    let bundle = Rc::new(bundle);

    // 1. Hero Header
    outer.append(&build_hero_header(ctx, &bundle));

    // 2. Interactive 4-Pillar Trust & Fit Strip
    outer.append(&build_four_pillar_strip(ctx, &bundle));

    // 3. 5-Tab Installed App Lifecycle Cockpit (`adw::ViewSwitcher` + `adw::ViewStack`)
    outer.append(&build_lifecycle_cockpit(ctx, &bundle));

    let clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .child(&outer)
        .build();

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

fn build_hero_header(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let hero = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(18)
        .css_classes(["boreal-section-card"])
        .build();

    let icon = gtk4::Image::new();
    load_app_icon_into(
        ctx,
        &icon,
        bundle.app.icon_local_path.clone(),
        bundle.app.canonical_id.clone(),
        bundle.primary_pkg.as_ref().map(|p| p.origin.clone()),
        bundle.app.app_kind,
        64,
    );
    icon.set_valign(gtk4::Align::Start);
    hero.append(&icon);

    let meta_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .hexpand(true)
        .build();

    let title_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    title_row.append(
        &gtk4::Label::builder()
            .label(&bundle.app.display_name)
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );

    if let Some(ver) = bundle
        .primary_pkg
        .as_ref()
        .and_then(|p| p.installed_evr.as_deref().or(p.available_evr.as_deref()))
    {
        title_row.append(&build_pill(
            ver,
            "pill-muted",
            Some(&format!("Version {ver}")),
        ));
    }
    meta_col.append(&title_row);

    meta_col.append(
        &gtk4::Label::builder()
            .label(&bundle.app.summary)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["body"])
            .build(),
    );

    if let Some(ref dev) = bundle.app.developer_name {
        meta_col.append(
            &gtk4::Label::builder()
                .label(format!("By {dev}"))
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }

    if ctx.is_power_mode() {
        let tech = format!(
            "ID: {} · Kind: {} · License: {}",
            bundle.app.canonical_id,
            bundle.app.app_kind.as_str(),
            bundle.app.license_spdx.as_deref().unwrap_or("unspecified")
        );
        meta_col.append(
            &gtk4::Label::builder()
                .label(&tech)
                .xalign(0.0)
                .selectable(true)
                .css_classes(["boreal-code", "caption"])
                .build(),
        );
    }

    // Source badge + `[Compare N Sources ⇄]` button
    let source_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(4)
        .build();

    let origin_name = bundle
        .primary_pkg
        .as_ref()
        .map(|p| format!("{} ({})", p.origin, p.source_kind.as_str()))
        .unwrap_or_else(|| "Flathub".to_string());
    let (src_lbl, src_css) = primary_source_badge(&origin_name);
    source_row.append(&build_pill(
        &format!("Source: {src_lbl}"),
        src_css,
        Some(&format!("Active source {origin_name}")),
    ));

    let source_count = bundle.packages.len().max(1);
    let compare_btn = gtk4::Button::builder()
        .label(format!("Compare {source_count} Sources ⇄"))
        .css_classes(["flat", "caption"])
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
    source_row.append(&compare_btn);
    meta_col.append(&source_row);

    hero.append(&meta_col);

    // Right Primary Action Column (Install / Launch / Remove)
    let action_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();

    if bundle.is_installed {
        let launch_btn = gtk4::Button::builder()
            .label("Launch")
            .css_classes(["suggested-action", "pill"])
            .build();
        {
            let ctx = Rc::clone(ctx);
            let bundle = Rc::clone(bundle);
            launch_btn.connect_clicked(move |_| launch_app(&ctx, &bundle, false));
        }
        action_col.append(&launch_btn);

        let remove_btn = gtk4::Button::builder()
            .label("Remove…")
            .css_classes(["destructive-action", "pill"])
            .build();
        {
            let ctx = Rc::clone(ctx);
            let bundle = Rc::clone(bundle);
            remove_btn.connect_clicked(move |_| open_zap_uninstall_dialog(&ctx, &bundle));
        }
        action_col.append(&remove_btn);
    } else {
        let install_btn = gtk4::Button::builder()
            .label("Install")
            .css_classes(["suggested-action", "pill"])
            .build();
        {
            let ctx = Rc::clone(ctx);
            let bundle = Rc::clone(bundle);
            install_btn.connect_clicked(move |_| trigger_install_app(&ctx, &bundle));
        }
        action_col.append(&install_btn);

        if let Some(ref pkg) = bundle.primary_pkg
            && pkg.download_bytes > 0
        {
            action_col.append(
                &gtk4::Label::builder()
                    .label(format!(
                        "{} download",
                        format_bytes(pkg.download_bytes as u64)
                    ))
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
        }
    }

    hero.append(&action_col);
    hero
}

fn build_four_pillar_strip(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let strip = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .homogeneous(true)
        .css_classes(["boreal-trust-strip"])
        .build();
    strip.set_accessible_role(gtk4::AccessibleRole::Group);
    strip.update_property(&[gtk4::accessible::Property::Label(
        "Four-Pillar Trust and Hardware Fit Strip",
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

    let pillars = [
        ("Provenance Shield", prov_lbl.to_string(), prov_css, 0u8),
        (
            "Capability Nutrition",
            format!("{conf_lbl} ({})", a.confinement_holes.len()),
            conf_css,
            1u8,
        ),
        ("Health & Anti-Features", health_lbl, health_css, 2u8),
        ("Desktop & Hardware Fit", wl_lbl.to_string(), wl_css, 3u8),
    ];

    for (heading, value, css, pillar_idx) in pillars {
        let inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .build();
        inner.append(
            &gtk4::Label::builder()
                .label(heading)
                .xalign(0.0)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
        inner.append(&build_pill(&value, css, None));

        let btn = gtk4::Button::builder()
            .child(&inner)
            .css_classes(["boreal-trust-pill", "flat"])
            .build();
        btn.set_accessible_role(gtk4::AccessibleRole::Button);
        btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "{heading}: {value}. Click for full breakdown."
        ))]);

        let ctx_c = Rc::clone(ctx);
        let bundle_c = Rc::clone(bundle);
        btn.connect_clicked(move |_| open_trust_pillar_dialog(&ctx_c, &bundle_c, pillar_idx));
        strip.append(&btn);
    }

    strip
}

fn open_trust_pillar_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>, pillar_idx: u8) {
    let a = &bundle.assessment;
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(18)
        .margin_end(18)
        .build();

    let title = match pillar_idx {
        0 => "Pillar 1 · Provenance & Build Integrity",
        1 => "Pillar 2 · Capability Nutrition Card",
        2 => "Pillar 3 · Health & Anti-Features",
        _ => "Pillar 4 · Desktop & Hardware Fit",
    };

    // Always display full honest context focused on the chosen pillar
    match pillar_idx {
        0 => {
            let group = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(a.provenance.label()))
                .description(gtk4::glib::markup_escape_text(&a.provenance_reason))
                .build();
            let row_lic = adw::ActionRow::builder()
                .use_markup(false)
                .title("SPDX License")
                .subtitle(bundle.app.license_spdx.as_deref().unwrap_or("Not declared"))
                .build();
            row_lic.add_suffix(&build_pill(
                if a.is_foss {
                    "OSI/FSF FOSS"
                } else {
                    "Non-FOSS"
                },
                if a.is_foss { "pill-safe" } else { "pill-warn" },
                None,
            ));
            group.add(&row_lic);

            let row_scripts = adw::ActionRow::builder().use_markup(false)
                .title("Install-Time Privilege")
                .subtitle(if a.has_root_install_scripts {
                    "Root RPM install scripts may execute during installation (inspectable before commit)."
                } else {
                    "User-space sandboxed package — zero root install scripts."
                })
                .build();
            group.add(&row_scripts);
            body.append(&group);
        }
        1 => {
            let g_conf = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(a.confinement.label()))
                .description(gtk4::glib::markup_escape_text("Boreal strictly enforces the Anti-Paradox Law: unsandboxed host packages never outrank sandboxed Flatpaks."))
                .build();

            if a.portals.is_empty() {
                g_conf.add(
                    &adw::ActionRow::builder().use_markup(false)
                        .title("Dynamic Portals (Zero Standing Privilege)")
                        .subtitle("File Chooser, Screen Cast, Camera, and Notifications prompt interactively via xdg-desktop-portal.")
                        .build(),
                );
            } else {
                for p in &a.portals {
                    g_conf.add(
                        &adw::ActionRow::builder()
                            .use_markup(false)
                            .title(format!("Portal: {p}"))
                            .subtitle("Prompted dynamically per action (zero standing privilege)")
                            .build(),
                    );
                }
            }
            body.append(&g_conf);

            let g_holes = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(
                    "Static Sandbox Holes / Host Access",
                ))
                .build();
            if a.confinement_holes.is_empty() {
                g_holes.add(
                    &adw::ActionRow::builder()
                        .use_markup(false)
                        .title("No Static Sandbox Holes Detected")
                        .subtitle("Strict portal-only confinement.")
                        .build(),
                );
            } else {
                for hole in &a.confinement_holes {
                    g_holes.add(
                        &adw::ActionRow::builder()
                            .use_markup(false)
                            .title(hole)
                            .subtitle("Static standing capability")
                            .build(),
                    );
                }
            }
            body.append(&g_holes);
        }
        2 => {
            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text("Detected Anti-Features & Maintenance Health"))
                .description(gtk4::glib::markup_escape_text("Category A checks are 100% machine-verified from SPDX, DNF5 advisories, and Flatpak EOL metadata."))
                .build();
            if a.anti_features.is_empty() {
                g.add(
                    &adw::ActionRow::builder()
                        .use_markup(false)
                        .title("No Anti-Features Detected")
                        .subtitle("Active runtime, zero known unpatched CVEs in catalog.")
                        .build(),
                );
            } else {
                for af in &a.anti_features {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(&af.code)
                        .subtitle(&af.detail)
                        .build();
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
            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(a.wayland_fit.label()))
                .description(gtk4::glib::markup_escape_text(
                    "Local Wayland display, fractional scaling, and GPU media fit assessment.",
                ))
                .build();
            g.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Display Protocol")
                    .subtitle(a.wayland_fit.label())
                    .build(),
            );
            g.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Hybrid GPU Policy")
                    .subtitle(format!("{:?}", ctx.gpu_decision))
                    .build(),
            );
            let electron_row = adw::ActionRow::builder().use_markup(false)
                .title("Blurry Electron / Chromium Window on Scaled Wayland?")
                .subtitle("Apply safe `ELECTRON_OZONE_PLATFORM_HINT=auto` + `sockets=wayland;fallback-x11;` override.")
                .build();
            let fix_wayland_btn = gtk4::Button::builder()
                .label("Fix-It: Wayland Scaling…")
                .valign(gtk4::Align::Center)
                .build();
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
            electron_row.add_suffix(&fix_wayland_btn);
            g.add(&electron_row);

            let codec_row = adw::ActionRow::builder()
                .use_markup(false)
                .title("Fedora Media Codecs & Third-Party Repos")
                .subtitle(
                    "Enable official Cisco OpenH264 or configure fedora-third-party repositories.",
                )
                .build();
            let fix_codec_btn = gtk4::Button::builder()
                .label("Fix-It: Media Codecs…")
                .valign(gtk4::Align::Center)
                .build();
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
            codec_row.add_suffix(&fix_codec_btn);
            g.add(&codec_row);
            body.append(&g);
        }
    }

    present_adw_dialog(ctx, title, 580, 480, &body);
}

fn open_source_comparison_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(18)
        .margin_end(18)
        .build();

    let intro = gtk4::Label::builder()
        .label("Compare every deduplicated source side-by-side. Installed sources keep update affinity unless you explicitly migrate.")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    body.append(&intro);

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Available Sources"))
        .build();

    let installed_fp = bundle
        .packages
        .iter()
        .find(|p| p.is_installed && p.source_kind == SourceKind::Flatpak)
        .cloned();

    if bundle.packages.is_empty() {
        group.add(
            &adw::ActionRow::builder().use_markup(false)
                .title("No source records indexed yet")
                .subtitle("Run boreal-sync to compare Fedora RPM, Fedora OCI Flatpak, and Flathub side-by-side.")
                .build(),
        );
    } else {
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
                flathub_verified: bundle.app.is_verified
                    && pkg.origin.eq_ignore_ascii_case("flathub"),
                has_build_log_url: bundle.app.is_verified,
                has_public_manifest: pkg.source_kind == SourceKind::Flatpak,
                has_proprietary_tag: !bundle.app.is_foss,
                ..Default::default()
            });
            let (conf, _) = classify_confinement(pkg.source_kind, &bundle.permissions, &[]);
            let ver = pkg
                .installed_evr
                .as_deref()
                .or(pkg.available_evr.as_deref())
                .unwrap_or("latest");
            let size_txt = if pkg.install_bytes > 0 {
                format_bytes(pkg.install_bytes as u64)
            } else if pkg.download_bytes > 0 {
                format!("{} dl", format_bytes(pkg.download_bytes as u64))
            } else {
                "size unknown".to_string()
            };

            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(format!(
                    "{} ({} · {})",
                    pkg.origin,
                    pkg.source_kind.as_str(),
                    pkg.scope.as_str()
                ))
                .subtitle(format!(
                    "Version: {ver} · {} · {} · {size_txt}",
                    tier.label(),
                    conf.label()
                ))
                .build();

            if pkg.is_installed {
                row.add_suffix(&build_pill("Installed", "pill-safe", None));
            } else if pkg.source_kind == SourceKind::Flatpak
                && let Some(ref cur_fp) = installed_fp
                && cur_fp.origin != pkg.origin
            {
                let migrate_btn = gtk4::Button::builder()
                    .label("⇄ Migrate Source & Keep Data")
                    .valign(gtk4::Align::Center)
                    .css_classes(["suggested-action"])
                    .build();
                let ctx_m = Rc::clone(ctx);
                let from_pkg = cur_fp.clone();
                let to_pkg = pkg.clone();
                migrate_btn.connect_clicked(move |_| {
                    trigger_flatpak_migration(&ctx_m, &from_pkg, &to_pkg);
                });
                row.add_suffix(&migrate_btn);
            } else {
                let use_btn = gtk4::Button::builder()
                    .label("Install")
                    .valign(gtk4::Align::Center)
                    .build();
                let ctx_i = Rc::clone(ctx);
                let pkg_c = pkg.clone();
                let name = bundle.app.display_name.clone();
                use_btn.connect_clicked(move |_| {
                    install_single_package(&ctx_i, &name, &pkg_c);
                });
                row.add_suffix(&use_btn);
            }
            group.add(&row);
        }
    }

    body.append(&group);
    present_adw_dialog(
        ctx,
        &format!("Compare Sources — {}", bundle.app.display_name),
        680,
        520,
        &body,
    );
}

fn trigger_flatpak_migration(
    ctx: &Rc<AppContext>,
    from_pkg: &PackageRecord,
    to_pkg: &PackageRecord,
) {
    let backend = FlatpakBackend::new();
    let plan_res = backend.plan_migration(
        &from_pkg.pkg_name,
        &from_pkg.origin,
        &to_pkg.pkg_name,
        &to_pkg.origin,
        from_pkg.installed_evr.as_deref(),
        to_pkg.available_evr.as_deref(),
        from_pkg.scope,
    );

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
                download_bytes: to_pkg.download_bytes.max(0) as u64,
                disk_delta_bytes: (to_pkg.install_bytes - from_pkg.install_bytes),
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
                total_download_bytes: to_pkg.download_bytes.max(0) as u64,
                net_disk_delta_bytes: to_pkg.install_bytes - from_pkg.install_bytes,
                supports_recommends_toggle: false,
                initial_include_recommends: true,
                primary_button_label: "Migrate & Keep Data".to_string(),
                destructive: false,
            };
            open_tx_dialog(ctx, spec);
        }
        Err(err) => ctx.toast(&format!("Cannot plan migration: {err}")),
    }
}

/// 5-Tab Installed App Lifecycle Cockpit (`Overview`, `Permissions`, `Storage & Data`, `Versions & Rollback`, `Add-ons & Plugins`).
fn build_lifecycle_cockpit(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let wrapper = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();

    let stack = adw::ViewStack::new();

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    let tab_bar_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .halign(gtk4::Align::Center)
        .build();
    tab_bar_card.append(&switcher);
    wrapper.append(&tab_bar_card);

    // Tab 1: Overview
    let overview = build_tab_overview(ctx, bundle);
    stack.add_titled_with_icon(
        &overview,
        Some("overview"),
        "Overview",
        "document-properties-symbolic",
    );

    // Tab 2: Permissions (Flatseal Parity!)
    let permissions = build_tab_permissions(ctx, bundle);
    stack.add_titled_with_icon(
        &permissions,
        Some("permissions"),
        "Permissions",
        "security-high-symbolic",
    );

    // Tab 3: Storage & Data (Warehouse Parity!)
    let storage = build_tab_storage(ctx, bundle);
    stack.add_titled_with_icon(
        &storage,
        Some("storage"),
        "Storage & Data",
        "drive-harddisk-symbolic",
    );

    // Tab 4: Versions & Rollback
    let versions = build_tab_versions(ctx, bundle);
    stack.add_titled_with_icon(
        &versions,
        Some("versions"),
        "Versions & Rollback",
        "document-open-recent-symbolic",
    );

    // Tab 5: Add-ons & Plugins
    let addons = build_tab_addons(ctx, bundle);
    stack.add_titled_with_icon(
        &addons,
        Some("addons"),
        "Add-ons & Plugins",
        "application-x-addon-symbolic",
    );

    wrapper.append(&stack);
    wrapper
}

fn build_tab_overview(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();

    // Quick Lifecycle Actions (Launch, dGPU Launch, Open Config Folder)
    if bundle.is_installed {
        let actions_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text("App Lifecycle Actions"))
            .build();

        let row_launch = adw::ActionRow::builder()
            .use_markup(false)
            .title("Launch Application")
            .subtitle("Start using default desktop graphics or discrete GPU via switcherooctl")
            .build();
        let btn_run = gtk4::Button::builder()
            .label("Launch")
            .valign(gtk4::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        {
            let ctx = Rc::clone(ctx);
            let b = Rc::clone(bundle);
            btn_run.connect_clicked(move |_| launch_app(&ctx, &b, false));
        }
        let btn_dgpu = gtk4::Button::builder()
            .label("Launch on dGPU")
            .valign(gtk4::Align::Center)
            .build();
        {
            let ctx = Rc::clone(ctx);
            let b = Rc::clone(bundle);
            btn_dgpu.connect_clicked(move |_| launch_app(&ctx, &b, true));
        }
        row_launch.add_suffix(&btn_dgpu);
        row_launch.add_suffix(&btn_run);
        actions_group.add(&row_launch);

        let cfg_dir = app_config_dir(&bundle.app.canonical_id, bundle.primary_pkg.as_ref());
        let row_cfg = adw::ActionRow::builder()
            .use_markup(false)
            .title("Open Configuration & Data Folder")
            .subtitle(cfg_dir.display().to_string())
            .build();
        let btn_open_cfg = gtk4::Button::builder()
            .label("Open Folder")
            .valign(gtk4::Align::Center)
            .build();
        {
            let ctx = Rc::clone(ctx);
            let path = cfg_dir.clone();
            btn_open_cfg.connect_clicked(move |_| {
                let _ = std::process::Command::new("xdg-open").arg(&path).spawn();
                ctx.toast(&format!("Opened {}", path.display()));
            });
        }
        row_cfg.add_suffix(&btn_open_cfg);
        actions_group.add(&row_cfg);
        col.append(&actions_group);
    }

    // Description & Runtime Info
    let about_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("About"))
        .build();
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
        .selectable(true)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    let desc_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .css_classes(["boreal-section-card"])
        .build();
    desc_card.append(&desc_lbl);
    about_group.add(&desc_card);

    if let Some(ref pkg) = bundle.primary_pkg {
        if let Some(ref rt) = pkg.flatpak_runtime {
            let row_rt = adw::ActionRow::builder()
                .use_markup(false)
                .title("Flatpak Runtime")
                .subtitle(rt)
                .build();
            if let Some(ref eol) = pkg.flatpak_eol {
                row_rt.add_suffix(&build_pill(&format!("EOL: {eol}"), "pill-danger", None));
            } else {
                row_rt.add_suffix(&build_pill("Supported", "pill-safe", None));
            }
            about_group.add(&row_rt);
        }
        if let Some(ref url) = bundle.app.homepage_url {
            about_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Homepage")
                    .subtitle(url)
                    .build(),
            );
        }
    }
    col.append(&about_group);

    // CLI Binaries & Command Examples
    let overlay = ctx.cli_overlay();
    let cli_match = overlay.iter().find(|c| {
        format!("cli:{}", c.rpm) == bundle.app.canonical_id
            || bundle.packages.iter().any(|p| p.pkg_name == c.rpm)
    });
    if !bundle.binaries.is_empty() || cli_match.is_some() {
        let cli_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text(
                "Command-Line Binaries & Examples",
            ))
            .build();
        for bin in bundle.binaries.iter().take(12) {
            cli_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&bin.bin_name)
                    .subtitle(&bin.full_path)
                    .build(),
            );
        }
        if let Some(entry) = cli_match
            && let Some(ref ex) = entry.example
        {
            let ex_row = adw::ActionRow::builder()
                .use_markup(false)
                .title("Example Command")
                .subtitle(ex)
                .build();
            let copy_btn = gtk4::Button::builder()
                .label("Copy")
                .valign(gtk4::Align::Center)
                .build();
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

/// Tab 2: Live Flatseal-Parity Permissions Editor!
fn build_tab_permissions(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();

    let is_flatpak = bundle
        .primary_pkg
        .as_ref()
        .is_some_and(|p| p.source_kind == SourceKind::Flatpak);

    if !is_flatpak {
        let host_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text("Unsandboxed Host Package"))
            .description(gtk4::glib::markup_escape_text(
                "This package runs directly on the host without a Flatpak bubblewrap sandbox.",
            ))
            .build();
        let row = adw::ActionRow::builder().use_markup(false)
            .title("Full User-Space Host Access")
            .subtitle("Has direct access to your home directory, network, session D-Bus, and host devices. Install the verified Flathub build from Compare Sources for strict portal confinement.")
            .build();
        row.add_suffix(&build_pill("Unsandboxed Host", "pill-warn", None));
        host_group.add(&row);
        col.append(&host_group);
        return col;
    }

    // Section A: Dynamic Portals (zero standing privilege)
    let portals_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Dynamic Portals (Zero Standing Privilege)"))
        .description(gtk4::glib::markup_escape_text("Granted on-demand per user prompt via xdg-desktop-portal — never standing sandbox holes."))
        .build();
    for (title, sub) in [
        (
            "File Chooser Portal",
            "Access only files you explicitly pick in a native dialog",
        ),
        (
            "PipeWire Screen Cast & Camera",
            "Interactive permission dialog before capturing screen or webcam",
        ),
        (
            "Background & Notification Portals",
            "Controlled desktop notifications and background activity",
        ),
    ] {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(title)
            .subtitle(sub)
            .build();
        row.add_suffix(&build_pill("Portal", "pill-safe", None));
        portals_group.add(&row);
    }
    col.append(&portals_group);

    // Section B: Static Sandbox Switches wired live to FlatpakBackend::set_user_override
    let app_id = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.pkg_name.clone())
        .unwrap_or_else(|| bundle.app.canonical_id.clone());

    let fp = FlatpakBackend::new();
    let eff_res = fp.get_effective_permissions(&app_id);

    let static_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Static Sandbox Overrides (Flatseal Parity)"))
        .description(gtk4::glib::markup_escape_text("Changes write atomically to ~/.local/share/flatpak/overrides/<app-id> and apply on next app launch."))
        .build();

    let (init_home, init_net, init_dri, init_wayland, init_x11, can_edit, raw_summary) =
        match &eff_res {
            Ok(eff) => {
                let s = &eff.effective;
                let summary = format!(
                    "filesystems={:?}\nsockets={:?}\ndevices={:?}\nshared={:?}",
                    s.filesystems, s.sockets, s.devices, s.shared
                );
                (
                    s.filesystems.contains("home") || s.filesystems.contains("home:rw"),
                    s.shared.contains("network"),
                    s.devices.contains("dri"),
                    s.sockets.contains("wayland"),
                    s.sockets.contains("fallback-x11") || s.sockets.contains("x11"),
                    true,
                    summary,
                )
            }
            Err(_) => {
                // Fallback preview from catalog static permissions if not installed yet
                let has = |cat: &str, tgt: &str| {
                    bundle
                        .permissions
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
                    "Install this Flatpak to edit live overrides.".to_string(),
                )
            }
        };

    let updating_guard = Rc::new(Cell::new(false));

    let sw_home = make_perm_switch(
        "Home Folder (filesystem=home)",
        "Static read/write access to your entire $HOME directory",
        init_home,
        can_edit,
    );
    let sw_net = make_perm_switch(
        "Network Access (share=network)",
        "Allow outbound and local network connections",
        init_net,
        can_edit,
    );
    let sw_dri = make_perm_switch(
        "GPU Acceleration (device=dri)",
        "Hardware OpenGL / Vulkan / VA-API acceleration",
        init_dri,
        can_edit,
    );
    let sw_wayland = make_perm_switch(
        "Wayland Windowing (socket=wayland)",
        "Native Wayland display socket",
        init_wayland,
        can_edit,
    );
    let sw_x11 = make_perm_switch(
        "X11 Fallback (socket=fallback-x11)",
        "Legacy XWayland fallback when native Wayland is unavailable",
        init_x11,
        can_edit,
    );

    wire_perm_switch(ctx, &sw_home, &app_id, &updating_guard, |active| {
        let mut d = PermissionOverrideDiff::default();
        if active {
            d.filesystems_add.push("home".to_string());
        } else {
            d.filesystems_remove.push("home".to_string());
        }
        d
    });
    wire_perm_switch(ctx, &sw_net, &app_id, &updating_guard, |active| {
        let mut d = PermissionOverrideDiff::default();
        if active {
            d.shared_add.push("network".to_string());
        } else {
            d.shared_remove.push("network".to_string());
        }
        d
    });
    wire_perm_switch(ctx, &sw_dri, &app_id, &updating_guard, |active| {
        let mut d = PermissionOverrideDiff::default();
        if active {
            d.devices_add.push("dri".to_string());
        } else {
            d.devices_remove.push("dri".to_string());
        }
        d
    });
    wire_perm_switch(ctx, &sw_wayland, &app_id, &updating_guard, |active| {
        let mut d = PermissionOverrideDiff::default();
        if active {
            d.sockets_add.push("wayland".to_string());
        } else {
            d.sockets_remove.push("wayland".to_string());
        }
        d
    });
    wire_perm_switch(ctx, &sw_x11, &app_id, &updating_guard, |active| {
        let mut d = PermissionOverrideDiff::default();
        if active {
            d.sockets_add.push("fallback-x11".to_string());
        } else {
            d.sockets_remove.push("fallback-x11".to_string());
        }
        d
    });

    static_group.add(&sw_home);
    static_group.add(&sw_net);
    static_group.add(&sw_dri);
    static_group.add(&sw_wayland);
    static_group.add(&sw_x11);

    // `[Reset to Defaults]` button
    let reset_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Reset User Overrides")
        .subtitle("Remove ~/.local/share/flatpak/overrides/<app-id> and restore manifest defaults")
        .build();
    let reset_btn = gtk4::Button::builder()
        .label("Reset to Defaults")
        .valign(gtk4::Align::Center)
        .sensitive(can_edit)
        .build();
    {
        let ctx_r = Rc::clone(ctx);
        let id_r = app_id.clone();
        let guard = Rc::clone(&updating_guard);
        let sws = (
            sw_home.clone(),
            sw_net.clone(),
            sw_dri.clone(),
            sw_wayland.clone(),
            sw_x11.clone(),
        );
        reset_btn.connect_clicked(move |_| {
            let fp = FlatpakBackend::new();
            match fp.reset_user_overrides(&id_r) {
                Ok(removed) => {
                    if let Ok(eff) = fp.get_effective_permissions(&id_r) {
                        guard.set(true);
                        sws.0.set_active(
                            eff.effective.filesystems.contains("home")
                                || eff.effective.filesystems.contains("home:rw"),
                        );
                        sws.1.set_active(eff.effective.shared.contains("network"));
                        sws.2.set_active(eff.effective.devices.contains("dri"));
                        sws.3.set_active(eff.effective.sockets.contains("wayland"));
                        sws.4.set_active(
                            eff.effective.sockets.contains("fallback-x11")
                                || eff.effective.sockets.contains("x11"),
                        );
                        guard.set(false);
                    }
                    ctx_r.toast(if removed {
                        "User overrides reset to manifest defaults"
                    } else {
                        "Already using default manifest permissions"
                    });
                }
                Err(err) => ctx_r.toast(&format!("Reset failed: {err}")),
            }
        });
    }
    reset_row.add_suffix(&reset_btn);
    static_group.add(&reset_row);

    // 1-click Blurry Electron Wayland Scaling Fix-It shortcut right in Permissions
    let wayland_fix_row = adw::ActionRow::builder().use_markup(false)
        .title("Blurry Electron App on Scaled Wayland?")
        .subtitle("Apply `ELECTRON_OZONE_PLATFORM_HINT=auto` + `sockets=wayland;fallback-x11;` (or hardened `!x11`).")
        .build();
    let wayland_fix_btn = gtk4::Button::builder()
        .label("Wayland Fix-It…")
        .valign(gtk4::Align::Center)
        .build();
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
        let raw_exp = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Raw Effective Flatpak Context (Power Mode)")
            .build();
        let lbl = gtk4::Label::builder()
            .label(&raw_summary)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["boreal-code", "caption"])
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(12)
            .build();
        raw_exp.add_row(&lbl);
        let raw_group = adw::PreferencesGroup::new();
        raw_group.add(&raw_exp);
        col.append(&raw_group);
    }

    col
}

fn make_perm_switch(title: &str, subtitle: &str, active: bool, sensitive: bool) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .active(active)
        .sensitive(sensitive)
        .build();
    row.update_property(&[gtk4::accessible::Property::Label(title)]);
    row
}

fn wire_perm_switch(
    ctx: &Rc<AppContext>,
    row: &adw::SwitchRow,
    app_id: &str,
    guard: &Rc<Cell<bool>>,
    build_diff: impl Fn(bool) -> PermissionOverrideDiff + 'static,
) {
    let ctx = Rc::clone(ctx);
    let id = app_id.to_string();
    let guard = Rc::clone(guard);
    row.connect_active_notify(move |sw| {
        if guard.get() {
            return;
        }
        let diff = build_diff(sw.is_active());
        let fp = FlatpakBackend::new();
        match fp.set_user_override(&id, &diff) {
            Ok(_) => ctx.toast(&format!("Saved Flatpak permission override for {id}")),
            Err(err) => ctx.toast(&format!("Failed to write override: {err}")),
        }
    });
}

/// Tab 3: Live Warehouse-Parity Storage, CoW Snapshots & 3-Checkbox Clean Uninstall ("Zap")!
fn build_tab_storage(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();

    let app_id = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.pkg_name.clone())
        .unwrap_or_else(|| bundle.app.canonical_id.clone());

    let app_bytes = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.install_bytes.max(0) as u64)
        .unwrap_or(0);
    let var_app_dir = FlatpakBackend::new().paths().var_app_dir.join(&app_id);
    let cache_bytes = quick_dir_bytes(&var_app_dir.join("cache"));
    let total_var_bytes = quick_dir_bytes(&var_app_dir);
    let data_bytes = total_var_bytes.saturating_sub(cache_bytes);

    // Visual Footprint Bar
    let fp_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .css_classes(["boreal-section-card"])
        .build();
    fp_card.append(
        &gtk4::Label::builder()
            .label("Storage Footprint Breakdown")
            .xalign(0.0)
            .css_classes(["title-4"])
            .build(),
    );

    let bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(2)
        .overflow(gtk4::Overflow::Hidden)
        .css_classes(["boreal-storage-bar"])
        .build();
    bar.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Storage breakdown: App {}, User Data {}, Cache {}",
        format_bytes(app_bytes),
        format_bytes(data_bytes),
        format_bytes(cache_bytes)
    ))]);

    let sum = (app_bytes + data_bytes + cache_bytes).max(1);
    let seg_w = |b: u64| ((b as f64 / sum as f64) * 320.0).round().max(8.0) as i32;
    let s_app = gtk4::Box::builder()
        .width_request(seg_w(app_bytes))
        .hexpand(app_bytes >= data_bytes)
        .css_classes(["seg-app"])
        .build();
    let s_data = gtk4::Box::builder()
        .width_request(seg_w(data_bytes))
        .css_classes(["seg-data"])
        .build();
    let s_cache = gtk4::Box::builder()
        .width_request(seg_w(cache_bytes))
        .css_classes(["seg-cache"])
        .build();
    bar.append(&s_app);
    bar.append(&s_data);
    bar.append(&s_cache);
    fp_card.append(&bar);

    let legend = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    legend.append(&build_pill(
        &format!("App: {}", format_bytes(app_bytes)),
        "pill-accent",
        None,
    ));
    legend.append(&build_pill(
        &format!("User Data: {}", format_bytes(data_bytes)),
        "pill-safe",
        None,
    ));
    legend.append(&build_pill(
        &format!("Cache: {}", format_bytes(cache_bytes)),
        "pill-warn",
        None,
    ));
    fp_card.append(&legend);
    col.append(&fp_card);

    // CoW Snapshots Group
    let snap_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("App Data Snapshots (Btrfs CoW / tar.zst)"))
        .description(gtk4::glib::markup_escape_text("Instant reflink snapshot of ~/.var/app/<id> and Flatpak overrides before major changes."))
        .build();

    let take_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Take CoW Snapshot Now")
        .subtitle(format!("Directory: {}", var_app_dir.display()))
        .build();
    let take_btn = gtk4::Button::builder()
        .label("Take CoW Snapshot")
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .sensitive(var_app_dir.is_dir())
        .build();
    take_row.add_suffix(&take_btn);
    snap_group.add(&take_row);

    let snap_list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();

    let refresh_snaps: Rc<dyn Fn()> = {
        let ctx_s = Rc::clone(ctx);
        let id_s = app_id.clone();
        let snap_list_box = snap_list_box.clone();
        Rc::new(move || {
            while let Some(ch) = snap_list_box.first_child() {
                snap_list_box.remove(&ch);
            }
            let fp = FlatpakBackend::new();
            let snaps = fp.list_snapshots(Some(&id_s)).unwrap_or_default();
            if snaps.is_empty() {
                snap_list_box.append(
                    &gtk4::Label::builder()
                        .label("No snapshots recorded yet for this app.")
                        .xalign(0.0)
                        .css_classes(["dim-label", "caption"])
                        .margin_top(6)
                        .build(),
                );
            } else {
                let g = adw::PreferencesGroup::new();
                for snap in snaps {
                    let mode_txt = match snap.storage_mode {
                        boreal_backends::SnapshotStorageMode::BtrfsReflink => "Btrfs CoW",
                        boreal_backends::SnapshotStorageMode::TarZst => "tar.zst",
                    };
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(format!(
                            "{} ({mode_txt})",
                            format_timestamp_short(snap.created_at)
                        ))
                        .subtitle(format!(
                            "ID: {} · {} · SHA256 {}…",
                            snap.snapshot_id,
                            format_bytes(snap.original_bytes),
                            &snap.sha256_digest[..12.min(snap.sha256_digest.len())]
                        ))
                        .build();
                    let restore_btn = gtk4::Button::builder()
                        .label("Restore")
                        .valign(gtk4::Align::Center)
                        .build();
                    let ctx_r = Rc::clone(&ctx_s);
                    let app_id_r = snap.app_id.clone();
                    let snap_id_r = snap.snapshot_id.clone();
                    restore_btn.connect_clicked(move |_| {
                        let fp = FlatpakBackend::new();
                        match fp.restore_snapshot(&app_id_r, &snap_id_r) {
                            Ok(()) => ctx_r.toast("Snapshot restored cleanly!"),
                            Err(err) => ctx_r.toast(&format!("Restore failed: {err}")),
                        }
                    });
                    row.add_suffix(&restore_btn);
                    g.add(&row);
                }
                snap_list_box.append(&g);
            }
        })
    };

    refresh_snaps();
    {
        let ctx_t = Rc::clone(ctx);
        let id_t = app_id.clone();
        let refresh = Rc::clone(&refresh_snaps);
        take_btn.connect_clicked(move |_| {
            let fp = FlatpakBackend::new();
            match fp.snapshot_app_data(&id_t, Some("Manual Boreal GUI snapshot")) {
                Ok(snap) => {
                    ctx_t.toast(&format!(
                        "Snapshot {} created ({})",
                        snap.snapshot_id,
                        format_bytes(snap.original_bytes)
                    ));
                    refresh();
                }
                Err(err) => ctx_t.toast(&format!("Snapshot failed: {err}")),
            }
        });
    }

    col.append(&snap_group);
    col.append(&snap_list_box);

    // Clean Uninstall ("Zap")
    let zap_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(
            "Danger Zone — Clean Uninstall (\"Zap\")",
        ))
        .build();
    let zap_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Clean Uninstall & Residual Data Control")
        .subtitle(
            "Choose explicitly whether to remove the binary, cache, and personal ~/.var/app data.",
        )
        .build();
    let zap_btn = gtk4::Button::builder()
        .label("Clean Uninstall (\"Zap\")…")
        .valign(gtk4::Align::Center)
        .css_classes(["destructive-action"])
        .build();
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

/// 3-Checkbox Clean Uninstall ("Zap") `adw::AlertDialog` (Warehouse Parity!).
fn open_zap_uninstall_dialog(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    let extra = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .margin_top(8)
        .build();

    let cb_binary = gtk4::CheckButton::builder()
        .label("Remove application binary / package")
        .active(true)
        .build();
    let cb_cache = gtk4::CheckButton::builder()
        .label("Delete application cache files")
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

    let dlg = adw::AlertDialog::builder()
        .heading(format!("Clean Uninstall — {}", bundle.app.display_name))
        .body("Personal settings & data are preserved by default unless explicitly checked below.")
        .extra_child(&extra)
        .build();
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("uninstall", "Remove Selected");
    dlg.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);

    let ctx_c = Rc::clone(ctx);
    let bundle_c = Rc::clone(bundle);
    let parent: gtk4::Widget = ctx
        .window
        .borrow()
        .as_ref()
        .map(|w| w.clone().upcast::<gtk4::Widget>())
        .unwrap_or_else(|| ctx.nav_view.clone().upcast::<gtk4::Widget>());

    dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
        if resp != "uninstall" {
            return;
        }
        let remove_bin = cb_binary.is_active();
        let delete_data = cb_data.is_active();
        let take_snap = cb_snap.is_active();
        let clear_cache = cb_cache.is_active();

        let Some(pkg) = bundle_c.primary_pkg.clone() else {
            ctx_c.toast("No installed package record found to remove.");
            return;
        };
        let app_name = bundle_c.app.display_name.clone();

        if !remove_bin {
            if clear_cache && pkg.source_kind == SourceKind::Flatpak {
                let fp = FlatpakBackend::new();
                let cache_dir = fp.paths().var_app_dir.join(&pkg.pkg_name).join("cache");
                let _ = std::fs::remove_dir_all(&cache_dir);
                ctx_c.toast(&format!("Cleared cache for {app_name} (binary retained)"));
            } else {
                ctx_c.toast("No removal action selected.");
            }
            return;
        }

        let freed = -(pkg.install_bytes.max(0));
        let (action, detail) = match pkg.source_kind {
            SourceKind::Flatpak => (
                TxActionKind::FlatpakRemove {
                    display_name: app_name.clone(),
                    app_id: pkg.pkg_name.clone(),
                    scope: pkg.scope,
                    clear_cache,
                    delete_data,
                    snapshot_first: take_snap,
                },
                format!(
                    "{} ({}) · zap_data={delete_data} · snapshot_first={take_snap}",
                    pkg.origin,
                    pkg.scope.as_str()
                ),
            ),
            _ => (
                TxActionKind::RpmRemove {
                    targets: vec![pkg.pkg_name.clone()],
                },
                format!("{} (RPM)", pkg.origin),
            ),
        };

        let spec = TxPreviewSpec {
            title: format!("Remove {app_name}"),
            subtitle:
                "Review the pre-commit removal diff and live console output before executing."
                    .to_string(),
            action,
            items: vec![TxDiffItem {
                section: TxDiffSection::Removing,
                name: format!("{} ({})", pkg.pkg_name, pkg.arch),
                detail,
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

/// Tab 4: Versions & Rollback (EVR/Commit, Pin/Unpin via `StateDb::user_pins`, Commit Log).
fn build_tab_versions(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(
            "Installed Version, Channel & Pinning",
        ))
        .build();

    let evr = bundle
        .primary_pkg
        .as_ref()
        .and_then(|p| p.installed_evr.as_deref().or(p.available_evr.as_deref()))
        .unwrap_or("Not installed");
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

    let row_ver = adw::ActionRow::builder()
        .use_markup(false)
        .title("Current Version / Commit")
        .subtitle(format!("{evr} · Channel/Branch: {branch}"))
        .build();

    let is_pinned_initial = StateDb::open(&ctx.paths)
        .ok()
        .and_then(|db| {
            db.get_user_pin("app", &bundle.app.canonical_id, "pin_version")
                .ok()
                .flatten()
        })
        .is_some();

    let pin_btn = gtk4::ToggleButton::builder()
        .label(if is_pinned_initial {
            "Pinned (Click to Unpin)"
        } else {
            "Pin Current Version"
        })
        .active(is_pinned_initial)
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_p = Rc::clone(ctx);
        let target_key = bundle.app.canonical_id.clone();
        let pinned_val = evr.to_string();
        pin_btn.connect_toggled(move |btn| {
            let Ok(db) = StateDb::open(&ctx_p.paths) else {
                ctx_p.toast("Could not open state.db for pinning");
                return;
            };
            if btn.is_active() {
                let rec = UserPinRecord {
                    pin_id: 0,
                    target_kind: "app".to_string(),
                    target_key: target_key.clone(),
                    pref_kind: "pin_version".to_string(),
                    pref_value: pinned_val.clone(),
                    reason: "Pinned from Boreal GUI Lifecycle Cockpit".to_string(),
                    created_at: jiff::Timestamp::now().as_second(),
                    expires_at: None,
                };
                if db.upsert_user_pin(&rec).is_ok() {
                    btn.set_label("Pinned (Click to Unpin)");
                    ctx_p.toast("Version pinned in state.db::user_pins");
                }
            } else if db
                .remove_user_pin("app", &target_key, "pin_version")
                .is_ok()
            {
                btn.set_label("Pin Current Version");
                ctx_p.toast("Version unpinned");
            }
        });
    }
    row_ver.add_suffix(&pin_btn);
    group.add(&row_ver);
    col.append(&group);

    // Flatpak Commit History & Rollback
    if let Some(pkg) = bundle
        .primary_pkg
        .as_ref()
        .filter(|p| p.source_kind == SourceKind::Flatpak)
    {
        let hist_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text("OSTree Commit History & Rollback"))
            .description(gtk4::glib::markup_escape_text("Rollback automatically applies a Flatpak auto-mask so updates won't silently overwrite your pinned commit."))
            .build();
        let load_row = adw::ActionRow::builder()
            .use_markup(false)
            .title("Fetch Remote Commit Log")
            .subtitle(format!("Remote: {} · Ref: {}", pkg.origin, pkg.pkg_name))
            .build();
        let load_btn = gtk4::Button::builder()
            .label("Load Commits")
            .valign(gtk4::Align::Center)
            .build();
        load_row.add_suffix(&load_btn);
        hist_group.add(&load_row);
        col.append(&hist_group);

        let commits_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        col.append(&commits_box);

        let ctx_c = Rc::clone(ctx);
        let pkg_c = pkg.clone();
        load_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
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
                    while let Some(ch) = cbox.first_child() {
                        cbox.remove(&ch);
                    }
                    match res {
                        Ok(commits) if !commits.is_empty() => {
                            let g = adw::PreferencesGroup::new();
                            for c in commits.into_iter().take(8) {
                                let short: String = c.commit.chars().take(12).collect();
                                let r = adw::ActionRow::builder().use_markup(false)
                                    .title(if c.subject.is_empty() {
                                        format!("Commit {short}")
                                    } else {
                                        c.subject.clone()
                                    })
                                    .subtitle(format!("{} · {}", c.date, short))
                                    .build();
                                let rb_btn = gtk4::Button::builder()
                                    .label("Rollback & Pin")
                                    .valign(gtk4::Align::Center)
                                    .build();
                                let ctx_rb = Rc::clone(&ctx);
                                let commit_full = c.commit.clone();
                                let orig = origin_ui.clone();
                                let id_m = app_id_mask.clone();
                                rb_btn.connect_clicked(move |_| {
                                    let job = ctx_rb.start_activity(
                                        format!("Rollback {id_m} to {}", &commit_full[..12.min(commit_full.len())]),
                                        "flatpak",
                                    );
                                    let cw = Rc::downgrade(&ctx_rb);
                                    let orig_bg = orig.clone();
                                    let id_bg = id_m.clone();
                                    let ch_bg = commit_full.clone();
                                    ctx_rb.spawn_bg(
                                        async move {
                                            let fp = FlatpakBackend::new();
                                            fp.rollback_commit(scope, &orig_bg, &id_bg, &ch_bg)
                                                .await
                                                .map_err(|e| e.to_string())
                                        },
                                        move |out| {
                                            if let Some(ctx) = cw.upgrade() {
                                                match out {
                                                    Ok(_) => {
                                                        ctx.finish_activity(job, true, "Rollback applied");
                                                        ctx.toast("Commit rollback complete");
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
                            cbox.append(
                                &gtk4::Label::builder()
                                    .label("No historical commits returned (Fedora OCI remotes garbage-collect older tags; migrate to Flathub for full history).")
                                    .xalign(0.0)
                                    .wrap(true)
                                    .css_classes(["dim-label", "caption"])
                                    .build(),
                            );
                        }
                        Err(err) => {
                            cbox.append(
                                &gtk4::Label::builder()
                                    .label(format!("Commit log unavailable: {err}"))
                                    .xalign(0.0)
                                    .wrap(true)
                                    .css_classes(["dim-label", "caption"])
                                    .build(),
                            );
                        }
                    }
                },
            );
        });
    }

    col
}

/// Tab 5: Add-ons & Plugins (matching Flatpak extensions & catalog addons).
fn build_tab_addons(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) -> gtk4::Box {
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(
            "Extensions, Codecs & Plugins",
        ))
        .description(gtk4::glib::markup_escape_text(
            "Matching Flatpak extensions and optional add-ons discovered in your catalog.",
        ))
        .build();

    let mut found = 0usize;
    if let Some(db) = ctx.catalog.borrow().as_ref() {
        let prefix = format!("{}.", bundle.app.canonical_id);
        let engine = boreal_core::SearchEngine::new();
        let filters = boreal_core::SearchFilters {
            limit: 30,
            ..Default::default()
        };
        if let Ok(hits) = engine.search(db, &bundle.app.display_name, &filters) {
            for hit in hits {
                if hit.canonical_id != bundle.app.canonical_id
                    && (hit.app_kind == AppKind::Addon
                        || hit.app_kind == AppKind::ShellExtension
                        || hit.canonical_id.starts_with(&prefix))
                {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(&hit.display_name)
                        .subtitle(&hit.summary)
                        .build();
                    row.add_suffix(&build_pill(
                        if hit.installed_mask != 0 {
                            "Installed"
                        } else {
                            "Available"
                        },
                        if hit.installed_mask != 0 {
                            "pill-safe"
                        } else {
                            "pill-muted"
                        },
                        None,
                    ));
                    group.add(&row);
                    found += 1;
                }
            }
        }
    }

    if found == 0 {
        group.add(
            &adw::ActionRow::builder().use_markup(false)
                .title("No Separate Add-ons Found")
                .subtitle("Shared Flatpak VA-API / OpenH264 runtime extensions are automatically managed alongside your runtime.")
                .build(),
        );
    }

    col.append(&group);
    col
}

fn launch_app(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>, on_dgpu: bool) {
    let is_flatpak = bundle
        .primary_pkg
        .as_ref()
        .is_some_and(|p| p.source_kind == SourceKind::Flatpak);
    let app_id = bundle
        .primary_pkg
        .as_ref()
        .map(|p| p.pkg_name.clone())
        .unwrap_or_else(|| bundle.app.canonical_id.clone());

    let res = if on_dgpu {
        if is_flatpak {
            std::process::Command::new("switcherooctl")
                .args(["launch", "flatpak", "run", &app_id])
                .spawn()
        } else {
            let desktop = bundle
                .app
                .desktop_id
                .as_deref()
                .unwrap_or(&bundle.app.canonical_id);
            std::process::Command::new("switcherooctl")
                .args(["launch", "gtk-launch", desktop])
                .spawn()
        }
    } else if is_flatpak {
        std::process::Command::new("flatpak")
            .args(["run", &app_id])
            .spawn()
    } else {
        let desktop = bundle
            .app
            .desktop_id
            .as_deref()
            .unwrap_or(&bundle.app.canonical_id);
        std::process::Command::new("gtk-launch")
            .arg(desktop)
            .spawn()
    };

    match res {
        Ok(_) => ctx.toast(&format!(
            "Launched {}{}",
            bundle.app.display_name,
            if on_dgpu { " on dGPU" } else { "" }
        )),
        Err(err) => ctx.toast(&format!("Launch failed: {err}")),
    }
}

fn trigger_install_app(ctx: &Rc<AppContext>, bundle: &Rc<DetailBundle>) {
    if let Some(ref pkg) = bundle.primary_pkg {
        install_single_package(ctx, &bundle.app.display_name, pkg);
    } else {
        // Default Flathub install attempt by canonical ID
        let pkg = PackageRecord {
            package_id: 0,
            app_id: 0,
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            pkg_name: bundle.app.canonical_id.clone(),
            pkg_name_norm: bundle.app.canonical_id.to_ascii_lowercase(),
            arch: std::env::consts::ARCH.to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: bundle.app.canonical_id.clone(),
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

fn app_config_dir(canonical_id: &str, pkg: Option<&PackageRecord>) -> PathBuf {
    if pkg.is_some_and(|p| p.source_kind == SourceKind::Flatpak) {
        return FlatpakBackend::new().paths().var_app_dir.join(canonical_id);
    }
    directories::BaseDirs::new()
        .map(|b| b.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn quick_dir_bytes(path: &std::path::Path) -> u64 {
    if !path.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut steps = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            steps += 1;
            if steps > 4000 {
                return total;
            }
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                if meta.is_dir() {
                    stack.push(p);
                } else if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}
