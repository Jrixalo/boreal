// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Two-Lane Updates View — styled to Jrixalo Design System v2.0.1 ("Frosted Espresso"):
//! - Lane 1 (Ready Now — Zero Reboot): `[Update All Instant]` respecting persisted Skip/Pin state,
//!   compact CVE badges with full tooltips, per-package Skip/Unskip & Pin/Unpin toggles.
//! - Lane 2 (System, Drivers & Firmware — Applies on Next Restart): atomic `dnf5 offline` batch,
//!   `fwupd` UEFI capsules (with AC Power + TPM2 LUKS checklist), or Atomic `bootc`/`rpm-ostree`
//!   deployments + `[Review Transaction Diff]` dialog.
//! - Zero main-thread blocking I/O: catalog reads, `StateDb` pin loads/writes, and live backend
//!   probes run strictly off the GTK main thread.

use crate::daemon_client::DaemonClient;
use crate::icons::category_bucket_icon;
use crate::state::{AppContext, format_bytes, primary_source_badge};
use crate::views::detail::open_app_detail;
use crate::views::fixit::open_fixit_hub_dialog;
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::{
    build_pill, contextual_notice_alert, expander_row_icon, jx_alert, jx_empty_state,
    jx_section_overline, jx_stat_card, plain_action_row, plain_banner, plain_expander_row,
    plain_pref_group, row_icon,
};
use boreal_backends::{
    AtomicBackend, CatalogBackend, Dnf5Backend, FirmwareBackend, FirmwareBatteryGate,
    FirmwareUpdate, FlatpakBackend, FwupdBackend, HostProbe, OfflineStatus, OsDeploymentBackend,
    OsDeploymentStatus, TwoLaneClassifier, TwoLanePlan, UpdateItem,
};
use boreal_core::notices::ContextualNoticeKind;
use boreal_core::{
    AdvisoryRecord, BorealPaths, CatalogDb, HostMode, SourceKind, StateDb, UserPinRecord,
};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

const LANE_PAGE_SIZE: usize = 60;

#[derive(Debug, Clone, Default)]
struct UpdatePinState {
    skipped: HashSet<String>,
    pinned: HashSet<String>,
}

impl UpdatePinState {
    fn is_skipped(&self, item: &UpdateItem) -> bool {
        matches_pin_set(&self.skipped, item)
    }

    fn is_pinned(&self, item: &UpdateItem) -> bool {
        matches_pin_set(&self.pinned, item)
    }

    fn is_excluded(&self, item: &UpdateItem) -> bool {
        self.is_skipped(item) || self.is_pinned(item)
    }

    fn set_state(&mut self, pref_kind: &str, key: &str, pkg_name: &str, active: bool) {
        let set = if pref_kind == "skip_update" {
            &mut self.skipped
        } else {
            &mut self.pinned
        };
        let norm_key = key.trim().to_ascii_lowercase();
        let norm_pkg = pkg_name.trim().to_ascii_lowercase();
        if active {
            if !norm_key.is_empty() {
                set.insert(norm_key);
            }
        } else {
            if !norm_key.is_empty() {
                set.remove(&norm_key);
            }
            if !norm_pkg.is_empty() {
                set.remove(&norm_pkg);
            }
        }
    }
}

struct CatalogSeed {
    advisories: Vec<AdvisoryRecord>,
    updates: Vec<UpdateItem>,
    display_names: HashMap<String, String>,
    known_canonical_ids: HashSet<String>,
    pkg_to_canonical: HashMap<String, String>,
}

struct UpdatesSnapshot {
    plan: TwoLanePlan,
    advisories: Vec<AdvisoryRecord>,
    fw_updates: Vec<FirmwareUpdate>,
    battery_gate: Option<FirmwareBatteryGate>,
    offline_status: Option<OfflineStatus>,
    atomic_status: Option<OsDeploymentStatus>,
    host_mode: HostMode,
    pins: UpdatePinState,
    display_names: HashMap<String, String>,
    known_canonical_ids: HashSet<String>,
    pkg_to_canonical: HashMap<String, String>,
    probe_warnings: Vec<String>,
}

/// Build the Two-Lane Updates page.
pub fn build_updates_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    // ==================== Unboxed Horizontal Split Header ====================
    let header_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(16)
        .build();

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("SYSTEM & APP UPDATES"));
    title_col.append(
        &gtk4::Label::builder()
            .label("Software & System Updates")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label(
                "Live user-space updates separated from offline OS, driver, and firmware updates.",
            )
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    header_box.append(&title_col);

    let actions_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();

    let live_probe_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .margin_end(4)
        .visible(false)
        .build();
    let live_probe_spinner = gtk4::Spinner::builder()
        .spinning(false)
        .valign(gtk4::Align::Center)
        .build();
    live_probe_box.append(&live_probe_spinner);
    live_probe_box.append(
        &gtk4::Label::builder()
            .label("Checking live repos…")
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    actions_row.append(&live_probe_box);

    let refresh_content = adw::ButtonContent::builder()
        .icon_name("boreal-sync-symbolic")
        .label("Check Updates")
        .build();
    let refresh_btn = gtk4::Button::builder()
        .child(&refresh_content)
        .tooltip_text("Probe Flatpak, DNF5, fwupd, and Atomic OS backends for live updates")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    actions_row.append(&refresh_btn);

    let fixit_content = adw::ButtonContent::builder()
        .icon_name("boreal-fixit-symbolic")
        .label("Fix-It")
        .build();
    let fixit_btn = gtk4::Button::builder()
        .child(&fixit_content)
        .tooltip_text("Open Fix-It Recovery Assistant for update conflicts, disk space, GPG keys, or broken COPR repos")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    {
        let ctx_f = Rc::clone(ctx);
        fixit_btn.connect_clicked(move |_| open_fixit_hub_dialog(&ctx_f));
    }
    actions_row.append(&fixit_btn);

    header_box.append(&actions_row);
    outer.append(&header_box);

    // ==================== Responsive 4-Across JX Stat Strip ====================
    let stats_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(10)
        .row_spacing(10)
        .build();
    outer.append(&stats_flow);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();
    outer.append(&body);

    let generation: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let has_rendered_once: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    type LoadSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;
    let load_slot: LoadSlot = Rc::new(RefCell::new(None));

    let ctx_weak = Rc::downgrade(ctx);
    let outer_weak = outer.downgrade();
    let stats_weak = stats_flow.downgrade();
    let body_weak = body.downgrade();
    let btn_weak = refresh_btn.downgrade();
    let probe_box_weak = live_probe_box.downgrade();
    let probe_spin_weak = live_probe_spinner.downgrade();

    let load_updates: Rc<dyn Fn(bool)> = {
        let ctx_weak = ctx_weak.clone();
        let outer_weak = outer_weak.clone();
        let stats_weak = stats_weak.clone();
        let body_weak = body_weak.clone();
        let btn_weak = btn_weak.clone();
        let probe_box_weak = probe_box_weak.clone();
        let probe_spin_weak = probe_spin_weak.clone();
        let generation = Rc::clone(&generation);
        let has_rendered_once = Rc::clone(&has_rendered_once);
        let load_slot_weak = Rc::downgrade(&load_slot);

        Rc::new(move |force: bool| {
            let (Some(ctx), Some(_outer), Some(stats_flow), Some(body)) = (
                ctx_weak.upgrade(),
                outer_weak.upgrade(),
                stats_weak.upgrade(),
                body_weak.upgrade(),
            ) else {
                return;
            };

            let req_gen = generation.get().wrapping_add(1);
            generation.set(req_gen);
            let live_done_for_gen = Rc::new(Cell::new(false));

            if let Some(pb) = probe_box_weak.upgrade() {
                pb.set_visible(true);
            }
            if let Some(ps) = probe_spin_weak.upgrade() {
                ps.set_spinning(true);
            }
            if let Some(b) = btn_weak.upgrade() {
                b.set_sensitive(false);
            }

            // Stage A: Instant (< 2ms) local SQLite catalog seed render so the screen never stalls
            // on blank "—" skeleton placeholders while live DNF5/fwupd daemons are queried.
            if !has_rendered_once.get() {
                render_updates_stats_loading(&stats_flow);
                let paths_fast = ctx.paths.clone();
                let host_mode_fast = ctx
                    .host_profile
                    .borrow()
                    .as_ref()
                    .map(|h| h.mode)
                    .unwrap_or(HostMode::Unsupported);
                let ctx_fast = ctx_weak.clone();
                let stats_fast = stats_weak.clone();
                let body_fast = body_weak.clone();
                let gen_fast = Rc::clone(&generation);
                let live_flag_fast = Rc::clone(&live_done_for_gen);
                let rendered_fast = Rc::clone(&has_rendered_once);
                let slot_fast = load_slot_weak.clone();

                ctx.spawn_bg(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let seed = read_catalog_seed(&paths_fast);
                            let pins = load_pin_state_from_db(&paths_fast).unwrap_or_default();
                            let plan = TwoLaneClassifier::new().classify_with_firmware(
                                &seed.updates,
                                &[],
                                false,
                                false,
                            );
                            UpdatesSnapshot {
                                plan,
                                advisories: seed.advisories,
                                fw_updates: Vec::new(),
                                battery_gate: None,
                                offline_status: None,
                                atomic_status: None,
                                host_mode: host_mode_fast,
                                pins,
                                display_names: seed.display_names,
                                known_canonical_ids: seed.known_canonical_ids,
                                pkg_to_canonical: seed.pkg_to_canonical,
                                probe_warnings: Vec::new(),
                            }
                        })
                        .await
                        .ok()
                    },
                    move |snap_opt| {
                        if gen_fast.get() != req_gen || live_flag_fast.get() {
                            return;
                        }
                        let (Some(ctx), Some(stats_flow), Some(body), Some(snap)) = (
                            ctx_fast.upgrade(),
                            stats_fast.upgrade(),
                            body_fast.upgrade(),
                            snap_opt,
                        ) else {
                            return;
                        };
                        rendered_fast.set(true);
                        let on_recheck: Rc<dyn Fn()> = Rc::new(move || {
                            if let Some(slot) = slot_fast.upgrade()
                                && let Some(cb) = slot.borrow().clone()
                            {
                                cb(true);
                            }
                        });
                        render_updates_snapshot(
                            &ctx,
                            &stats_flow,
                            &body,
                            Rc::new(snap),
                            on_recheck,
                        );
                    },
                );
            } else {
                let _ = &body;
            }

            let paths = ctx.paths.clone();
            let ctx_done = ctx_weak.clone();
            let outer_done = outer_weak.clone();
            let stats_done = stats_weak.clone();
            let body_done = body_weak.clone();
            let btn_done = btn_weak.clone();
            let probe_box_done = probe_box_weak.clone();
            let probe_spin_done = probe_spin_weak.clone();
            let gen_done = Rc::clone(&generation);
            let rendered_done = Rc::clone(&has_rendered_once);
            let live_flag_done = Rc::clone(&live_done_for_gen);
            let slot_done = load_slot_weak.clone();

            ctx.spawn_bg(
                async move {
                    // 1. Read catalog seed + persisted user pins strictly off the GTK main thread
                    let (seed, pins, mut probe_warnings) = tokio::task::spawn_blocking(move || {
                        let mut warnings = Vec::new();
                        let seed = read_catalog_seed(&paths);
                        let pins = match load_pin_state_from_db(&paths) {
                            Ok(p) => p,
                            Err(err) => {
                                warnings.push(format!(
                                    "Could not load saved Skip/Pin preferences: {err}"
                                ));
                                UpdatePinState::default()
                            }
                        };
                        (seed, pins, warnings)
                    })
                    .await
                    .unwrap_or_else(|err| {
                        (
                            CatalogSeed {
                                advisories: Vec::new(),
                                updates: Vec::new(),
                                display_names: HashMap::new(),
                                known_canonical_ids: HashSet::new(),
                                pkg_to_canonical: HashMap::new(),
                            },
                            UpdatePinState::default(),
                            vec![format!("Background metadata read failed: {err}")],
                        )
                    });

                    let host = if !force {
                        match DaemonClient::get_host_profile_if_running().await {
                            Some(profile) => profile,
                            None => HostProbe::detect().await,
                        }
                    } else {
                        HostProbe::detect().await
                    };

                    // 2. Live fwupd firmware updates + battery/TPM2 gate
                    let mut fw_updates = Vec::new();
                    let mut battery_gate = None;
                    if host.has_fwupd {
                        let fw = FwupdBackend::new();
                        battery_gate = fw.battery_gate().await.ok();
                        match fw.list_updates().await {
                            Ok(list) => fw_updates = list,
                            Err(err) => probe_warnings
                                .push(format!("fwupd firmware update probe failed: {err}")),
                        }
                    }

                    // 3. Live DNF5 offline status (ephemeral session)
                    let mut offline_status = None;
                    let mut staged_pending = false;
                    if host.has_dnf5daemon && host.mode == HostMode::MutableFedora {
                        let dnf = Dnf5Backend::new();
                        match dnf.offline_status().await {
                            Ok(st) => {
                                staged_pending = st.pending;
                                offline_status = Some(st);
                            }
                            Err(err) => probe_warnings
                                .push(format!("DNF5 offline status probe failed: {err}")),
                        }
                    }

                    // 4. Atomic OS deployments if running Silverblue/Kinoite/bootc/Universal Blue
                    let atomic_status = if host.mode.is_atomic() {
                        let prefer_bootc =
                            matches!(host.mode, HostMode::AtomicBootc | HostMode::UniversalBlue);
                        match AtomicBackend::new(prefer_bootc).status().await {
                            Ok(st) => Some(st),
                            Err(err) => {
                                probe_warnings.push(format!(
                                    "Atomic OS deployment status probe failed: {err}"
                                ));
                                None
                            }
                        }
                    } else {
                        None
                    };

                    // 5. Build Two-Lane plan: use running boreald when !force, otherwise ALWAYS
                    //    probe live Flatpak and DNF5 backends directly (never gated on vacuous
                    //    `items.iter().all(...)`).
                    let daemon_plan = if !force {
                        DaemonClient::get_update_plan_if_running().await
                    } else {
                        None
                    };

                    let plan = if let Some(mut dplan) = daemon_plan {
                        enrich_plan_with_catalog(
                            &mut dplan,
                            &seed.updates,
                            &seed.advisories,
                            &seed.pkg_to_canonical,
                        );
                        dplan
                    } else {
                        let live_flatpak = if host.has_flatpak {
                            match FlatpakBackend::new().list_updates().await {
                                Ok(fp) => Some(fp),
                                Err(err) => {
                                    probe_warnings
                                        .push(format!("Flatpak update check failed: {err}"));
                                    None
                                }
                            }
                        } else {
                            None
                        };

                        let live_rpm = if host.has_dnf5daemon
                            && host.mode == HostMode::MutableFedora
                        {
                            match Dnf5Backend::new().list_upgrades().await {
                                Ok(rpms) => Some(rpms),
                                Err(err) => {
                                    probe_warnings.push(format!("DNF5 update check failed: {err}"));
                                    None
                                }
                            }
                        } else {
                            None
                        };

                        let items = merge_update_candidates(
                            seed.updates,
                            live_flatpak,
                            live_rpm,
                            &seed.advisories,
                            &seed.pkg_to_canonical,
                            force,
                        );
                        let tpm2_luks = battery_gate
                            .as_ref()
                            .map(|g| g.tpm2_luks_detected)
                            .unwrap_or(false);
                        let fw_for_classify = fw_updates.clone();
                        tokio::task::spawn_blocking(move || {
                            TwoLaneClassifier::new().classify_with_firmware(
                                &items,
                                &fw_for_classify,
                                staged_pending,
                                tpm2_luks,
                            )
                        })
                        .await
                        .unwrap_or_else(|_| TwoLanePlan {
                            lane1_live: Vec::new(),
                            lane2_offline_reboot: Vec::new(),
                            rpm_lane: None,
                            rpm_reboot_reasons: Vec::new(),
                            staged_offline_pending: staged_pending,
                            invalidation_warning: None,
                            has_uefi_capsule: false,
                            tpm2_luks_advisory: false,
                        })
                    };

                    UpdatesSnapshot {
                        plan,
                        advisories: seed.advisories,
                        fw_updates,
                        battery_gate,
                        offline_status,
                        atomic_status,
                        host_mode: host.mode,
                        pins,
                        display_names: seed.display_names,
                        known_canonical_ids: seed.known_canonical_ids,
                        pkg_to_canonical: seed.pkg_to_canonical,
                        probe_warnings,
                    }
                },
                move |snap| {
                    if gen_done.get() != req_gen {
                        return;
                    }
                    live_flag_done.set(true);
                    rendered_done.set(true);
                    if let Some(ps) = probe_spin_done.upgrade() {
                        ps.set_spinning(false);
                    }
                    if let Some(pb) = probe_box_done.upgrade() {
                        pb.set_visible(false);
                    }
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(_outer), Some(stats_flow), Some(body)) = (
                        ctx_done.upgrade(),
                        outer_done.upgrade(),
                        stats_done.upgrade(),
                        body_done.upgrade(),
                    ) else {
                        return;
                    };
                    let total_count =
                        snap.plan.lane1_live.len() + snap.plan.lane2_offline_reboot.len();
                    ctx.set_updates_badge(total_count);

                    let on_recheck: Rc<dyn Fn()> = Rc::new(move || {
                        if let Some(slot) = slot_done.upgrade()
                            && let Some(cb) = slot.borrow().clone()
                        {
                            cb(true);
                        }
                    });
                    render_updates_snapshot(&ctx, &stats_flow, &body, Rc::new(snap), on_recheck);
                },
            );
        })
    };
    *load_slot.borrow_mut() = Some(Rc::clone(&load_updates));

    {
        let load = Rc::clone(&load_updates);
        let _keep_slot = Rc::clone(&load_slot);
        refresh_btn.connect_clicked(move |_| {
            let _ = &_keep_slot;
            load(true);
        });
    }

    // Register keyed catalog-reload & post-tx hooks with weak widget guard
    {
        let outer_guard = outer.downgrade();
        let load = Rc::clone(&load_updates);
        ctx.register_reload_hook_keyed("updates", move || {
            if outer_guard.upgrade().is_some() {
                load(false);
            }
        });
    }
    {
        let outer_guard = outer.downgrade();
        let load = Rc::clone(&load_updates);
        ctx.register_tx_hook_keyed("updates", move || {
            if outer_guard.upgrade().is_some() {
                load(true);
            }
        });
    }

    load_updates(false);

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

fn read_catalog_seed(paths: &BorealPaths) -> CatalogSeed {
    let mut advisories = Vec::new();
    let mut updates = Vec::new();
    let mut display_names = HashMap::new();
    let mut known_canonical_ids = HashSet::new();
    let mut pkg_to_canonical = HashMap::new();

    if let Ok(db) = CatalogDb::open_current(paths) {
        advisories = db.list_advisories(true).unwrap_or_default();

        if let Ok(installed_apps) = db.list_installed_apps() {
            for app in installed_apps {
                known_canonical_ids.insert(app.canonical_id.clone());
                display_names.insert(app.canonical_id.clone(), app.display_name.clone());
                if let Ok(pkgs) = db.get_packages_for_app(app.app_id) {
                    for p in pkgs {
                        if !p.pkg_name.trim().is_empty() {
                            pkg_to_canonical
                                .entry(p.pkg_name.to_ascii_lowercase())
                                .or_insert_with(|| app.canonical_id.clone());
                        }
                    }
                }
            }
        }

        if let Ok(apps) = db.list_updatable_apps() {
            for app in apps {
                known_canonical_ids.insert(app.canonical_id.clone());
                display_names.insert(app.canonical_id.clone(), app.display_name.clone());
                if let Ok(pkgs) = db.get_packages_for_app(app.app_id) {
                    for p in pkgs.into_iter().filter(|p| p.has_update) {
                        pkg_to_canonical
                            .entry(p.pkg_name.to_ascii_lowercase())
                            .or_insert_with(|| app.canonical_id.clone());
                        let matching_advs: Vec<String> = advisories
                            .iter()
                            .filter(|a| a.packages.iter().any(|ap| ap.pkg_name == p.pkg_name))
                            .map(|a| a.advisory_id.clone())
                            .collect();
                        updates.push(UpdateItem {
                            canonical_id: app.canonical_id.clone(),
                            pkg_name: p.pkg_name,
                            arch: p.arch,
                            source_kind: p.source_kind,
                            origin: p.origin,
                            scope: p.scope,
                            installed_evr: p.installed_evr,
                            available_evr: p.available_evr.unwrap_or_default(),
                            download_bytes: p.download_bytes.max(0) as u64,
                            install_bytes: p.install_bytes.max(0) as u64,
                            is_security: app.has_security_update || !matching_advs.is_empty(),
                            advisory_ids: matching_advs,
                            requires_reboot_hint: false,
                            provides_shared_libs: false,
                            summary: if p.summary.is_empty() {
                                app.summary.clone()
                            } else {
                                p.summary.clone()
                            },
                            categories: app.categories.clone(),
                        });
                    }
                }
            }
        }
    }

    CatalogSeed {
        advisories,
        updates,
        display_names,
        known_canonical_ids,
        pkg_to_canonical,
    }
}

fn load_pin_state_from_db(paths: &BorealPaths) -> Result<UpdatePinState, String> {
    let db = StateDb::open(paths).map_err(|e| e.to_string())?;
    let now = jiff::Timestamp::now().as_second();
    let _ = db.prune_expired_pins(now);

    let mut state = UpdatePinState::default();
    if let Ok(skips) = db.list_user_pins(Some("skip_update")) {
        for rec in skips {
            if rec.expires_at.is_none_or(|exp| exp > now) {
                let k = rec.target_key.trim().to_ascii_lowercase();
                if !k.is_empty() {
                    state.skipped.insert(k);
                }
            }
        }
    }
    if let Ok(pins) = db.list_user_pins(Some("pin_version")) {
        for rec in pins {
            if rec.expires_at.is_none_or(|exp| exp > now) {
                let k = rec.target_key.trim().to_ascii_lowercase();
                if !k.is_empty() {
                    state.pinned.insert(k);
                }
            }
        }
    }
    Ok(state)
}

fn enrich_item_with_catalog(
    item: &mut UpdateItem,
    catalog_by_key: &HashMap<(SourceKind, String), &UpdateItem>,
    advisories: &[AdvisoryRecord],
    pkg_to_canonical: &HashMap<String, String>,
) {
    let key = (item.source_kind, item.pkg_name.to_ascii_lowercase());
    if let Some(cat) = catalog_by_key.get(&key) {
        if item.canonical_id.trim().is_empty() || item.canonical_id.starts_with("rpm:") {
            item.canonical_id = cat.canonical_id.clone();
        }
        if item.installed_evr.as_deref().unwrap_or("").is_empty() {
            item.installed_evr = cat.installed_evr.clone();
        }
        if item.available_evr.trim().is_empty() {
            item.available_evr = cat.available_evr.clone();
        }
        if item.summary.trim().is_empty() {
            item.summary = cat.summary.clone();
        }
        if item.download_bytes == 0 {
            item.download_bytes = cat.download_bytes;
        }
        if item.install_bytes == 0 {
            item.install_bytes = cat.install_bytes;
        }
        item.is_security |= cat.is_security;
        for adv_id in &cat.advisory_ids {
            if !item.advisory_ids.contains(adv_id) {
                item.advisory_ids.push(adv_id.clone());
            }
        }
    } else if (item.canonical_id.trim().is_empty() || item.canonical_id.starts_with("rpm:"))
        && let Some(cid) = pkg_to_canonical.get(&item.pkg_name.to_ascii_lowercase())
    {
        item.canonical_id = cid.clone();
    }

    for adv in advisories {
        if adv.packages.iter().any(|ap| ap.pkg_name == item.pkg_name)
            && !item.advisory_ids.contains(&adv.advisory_id)
        {
            item.advisory_ids.push(adv.advisory_id.clone());
            if adv.advisory_type.eq_ignore_ascii_case("security") || !adv.cve_ids.is_empty() {
                item.is_security = true;
            }
        }
    }
}

fn enrich_plan_with_catalog(
    plan: &mut TwoLanePlan,
    catalog_updates: &[UpdateItem],
    advisories: &[AdvisoryRecord],
    pkg_to_canonical: &HashMap<String, String>,
) {
    let catalog_by_key: HashMap<(SourceKind, String), &UpdateItem> = catalog_updates
        .iter()
        .map(|u| ((u.source_kind, u.pkg_name.to_ascii_lowercase()), u))
        .collect();
    for item in &mut plan.lane1_live {
        enrich_item_with_catalog(item, &catalog_by_key, advisories, pkg_to_canonical);
    }
    for item in &mut plan.lane2_offline_reboot {
        enrich_item_with_catalog(item, &catalog_by_key, advisories, pkg_to_canonical);
    }
}

/// Merge catalog-cached update items with live Flatpak and DNF5 results cleanly without
/// skipping live probes on empty or partial catalog lists.
fn merge_update_candidates(
    catalog_updates: Vec<UpdateItem>,
    live_flatpak: Option<Vec<UpdateItem>>,
    live_rpm: Option<Vec<UpdateItem>>,
    advisories: &[AdvisoryRecord],
    pkg_to_canonical: &HashMap<String, String>,
    force_live: bool,
) -> Vec<UpdateItem> {
    let catalog_by_key: HashMap<(SourceKind, String), &UpdateItem> = catalog_updates
        .iter()
        .map(|u| ((u.source_kind, u.pkg_name.to_ascii_lowercase()), u))
        .collect();

    let mut merged: Vec<UpdateItem> = Vec::new();
    let mut seen: HashSet<(SourceKind, String, String)> = HashSet::new();

    let mut push_dedup = |mut item: UpdateItem| {
        enrich_item_with_catalog(&mut item, &catalog_by_key, advisories, pkg_to_canonical);
        let dedup_key = (
            item.source_kind,
            item.pkg_name.to_ascii_lowercase(),
            item.scope.as_str().to_string(),
        );
        if seen.insert(dedup_key) {
            merged.push(item);
        }
    };

    // RPMs: prefer authoritative live DNF5 results when the probe succeeded; fall back to catalog on error.
    if let Some(rpms) = live_rpm {
        for r in rpms {
            push_dedup(r);
        }
    } else {
        for c in catalog_updates
            .iter()
            .filter(|u| u.source_kind == SourceKind::Rpm)
        {
            push_dedup(c.clone());
        }
    }

    // Flatpaks: include live results, and when not forcing a fresh check also preserve cached catalog hits.
    if let Some(fps) = live_flatpak {
        let had_live_fp = !fps.is_empty();
        for f in fps {
            push_dedup(f);
        }
        if !force_live && !had_live_fp {
            for c in catalog_updates
                .iter()
                .filter(|u| u.source_kind == SourceKind::Flatpak)
            {
                push_dedup(c.clone());
            }
        }
    } else {
        for c in catalog_updates
            .iter()
            .filter(|u| u.source_kind == SourceKind::Flatpak)
        {
            push_dedup(c.clone());
        }
    }

    // Preserve any other catalog update kinds (AppImage, Homebrew, Bootc, RpmOstree, Distrobox)
    for c in catalog_updates
        .iter()
        .filter(|u| !matches!(u.source_kind, SourceKind::Rpm | SourceKind::Flatpak))
    {
        push_dedup(c.clone());
    }

    merged
}

fn render_updates_stats_loading(flow: &gtk4::FlowBox) {
    while let Some(ch) = flow.first_child() {
        flow.remove(&ch);
    }
    let cards = [
        jx_stat_card("TOTAL UPDATES", "—", Some("Checking backends…")),
        jx_stat_card("INSTANT LANE 1", "—", Some("Zero reboot")),
        jx_stat_card("REBOOT LANE 2", "—", Some("Applies on restart")),
        jx_stat_card("SECURITY ADVISORIES", "—", Some("Scanning advisories…")),
    ];
    for card in cards {
        flow.insert(&card, -1);
        if let Some(child) = card.parent() {
            child.set_focusable(false);
        }
    }
}

fn render_updates_stats(flow: &gtk4::FlowBox, snap: &UpdatesSnapshot, pins: &UpdatePinState) {
    while let Some(ch) = flow.first_child() {
        flow.remove(&ch);
    }

    let l1_total = snap.plan.lane1_live.len();
    let l1_eligible = eligible_lane1_items(&snap.plan.lane1_live, pins).len();
    let l1_excluded = l1_total.saturating_sub(l1_eligible);
    let l2_total = snap.plan.lane2_offline_reboot.len();
    let total = l1_total + l2_total;

    let total_dl: u64 = snap
        .plan
        .lane1_live
        .iter()
        .chain(snap.plan.lane2_offline_reboot.iter())
        .map(|i| i.download_bytes)
        .sum();
    let security_items = snap
        .plan
        .lane1_live
        .iter()
        .chain(snap.plan.lane2_offline_reboot.iter())
        .filter(|i| i.is_security || !collect_cves_for_item(i, &snap.advisories).is_empty())
        .count();

    let total_note = if total_dl > 0 {
        format!("{} download", format_bytes(total_dl))
    } else if total == 0 {
        "System is current".to_string()
    } else {
        "Across both lanes".to_string()
    };

    let l1_note = if l1_excluded > 0 {
        format!("{l1_eligible} eligible · {l1_excluded} held")
    } else {
        "Zero reboot".to_string()
    };

    let l2_note = if snap.offline_status.as_ref().is_some_and(|s| s.pending) {
        "Offline update staged"
    } else {
        "Applies on restart"
    };

    let sec_note = if security_items > 0 {
        "Security & CVE fixes"
    } else {
        "No urgent advisories"
    };

    let cards = [
        jx_stat_card("TOTAL UPDATES", &total.to_string(), Some(&total_note)),
        jx_stat_card("INSTANT LANE 1", &l1_total.to_string(), Some(&l1_note)),
        jx_stat_card("REBOOT LANE 2", &l2_total.to_string(), Some(l2_note)),
        jx_stat_card(
            "SECURITY ADVISORIES",
            &security_items.to_string(),
            Some(sec_note),
        ),
    ];

    for card in cards {
        flow.insert(&card, -1);
        if let Some(child) = card.parent() {
            child.set_focusable(false);
        }
    }
}

fn render_updates_snapshot(
    ctx: &Rc<AppContext>,
    stats_flow: &gtk4::FlowBox,
    body: &gtk4::Box,
    snap: Rc<UpdatesSnapshot>,
    on_recheck: Rc<dyn Fn()>,
) {
    while let Some(ch) = body.first_child() {
        body.remove(&ch);
    }

    let pins_state = Rc::new(RefCell::new(snap.pins.clone()));
    render_updates_stats(stats_flow, &snap, &pins_state.borrow());

    // Surface backend probe warnings visibly via jx_alert("warning", ...)
    if !snap.probe_warnings.is_empty() {
        let detail = snap.probe_warnings.join("\n");
        body.append(&jx_alert(
            "warning",
            "boreal-warning-symbolic",
            "Some Update Backends Reported Errors",
            Some(&detail),
        ));
    }

    // Staged offline invalidation warning banner (`dnf5#2997`)
    if let Some(ref warn) = snap.plan.invalidation_warning {
        let banner = plain_banner(warn);
        banner.set_revealed(true);
        body.append(&banner);
    }

    let total_updates = snap.plan.lane1_live.len() + snap.plan.lane2_offline_reboot.len();
    if total_updates == 0 {
        let recheck_cb = Rc::clone(&on_recheck);
        body.append(&jx_empty_state(
            "boreal-check-symbolic",
            "Everything is Up to Date",
            "All installed Flatpaks, Fedora RPMs, drivers, and hardware firmware are current.",
            Some(("Check Again", Box::new(move || recheck_cb()))),
        ));

        // Still show staged offline status or Atomic deployment timeline if present
        if snap.offline_status.as_ref().is_some_and(|s| s.pending) || snap.host_mode.is_atomic() {
            let info_panel = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(12)
                .css_classes(["jx-panel"])
                .build();
            if let Some(ref st) = snap.offline_status
                && st.pending
            {
                let status_label = st.status.as_deref().unwrap_or("staged");
                info_panel.append(&jx_alert(
                    "info",
                    "boreal-reboot-symbolic",
                    "Staged Offline Upgrade Ready",
                    Some(&format!(
                        "A dnf5 offline transaction is staged (status: {status_label}) and will apply on your next restart."
                    )),
                ));
            }
            if snap.host_mode.is_atomic() {
                append_atomic_deployments_group(&info_panel, &snap);
            }
            body.append(&info_panel);
        }
        return;
    }

    // ==================== LANE 1: Ready Now — Zero Reboot ====================
    let lane1_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .css_classes(["jx-panel"])
        .build();

    let l1_badge = gtk4::Label::builder()
        .halign(gtk4::Align::Start)
        .css_classes(["boreal-lane-badge-live"])
        .build();
    lane1_card.append(&l1_badge);

    let l1_title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .build();
    l1_title_col.append(
        &gtk4::Label::builder()
            .label("Lane 1 · Ready Now — Zero Reboot")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build(),
    );
    l1_title_col.append(
        &gtk4::Label::builder()
            .label("Flatpaks, AppImages, Homebrew, live peripheral firmware, and clean whole-batch non-core RPMs.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    lane1_card.append(&l1_title_col);

    let l1_action_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let update_instant_btn = gtk4::Button::builder()
        .label("Update All Instant")
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    let l1_held_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .css_classes(["dim-label", "caption"])
        .build();
    l1_action_row.append(&update_instant_btn);
    l1_action_row.append(&l1_held_lbl);
    lane1_card.append(&l1_action_row);

    let sync_lane1_controls: Rc<dyn Fn()> = {
        let snap = Rc::clone(&snap);
        let pins = Rc::clone(&pins_state);
        let stats_weak = stats_flow.downgrade();
        let btn_weak = update_instant_btn.downgrade();
        let badge_weak = l1_badge.downgrade();
        let held_weak = l1_held_lbl.downgrade();

        Rc::new(move || {
            let p = pins.borrow();
            let total = snap.plan.lane1_live.len();
            let eligible = eligible_lane1_items(&snap.plan.lane1_live, &p);
            let eligible_count = eligible.len();
            let excluded_count = total.saturating_sub(eligible_count);

            if let Some(badge) = badge_weak.upgrade() {
                badge.set_label(&format!("{eligible_count} ready"));
            }
            if let Some(btn) = btn_weak.upgrade() {
                btn.set_sensitive(eligible_count > 0);
                if excluded_count > 0 && eligible_count > 0 {
                    btn.set_label(&format!("Update All Instant ({eligible_count})"));
                    btn.set_tooltip_text(Some(&format!(
                        "Update {eligible_count} eligible item(s); {excluded_count} skipped/pinned item(s) will be excluded"
                    )));
                } else if eligible_count == 0 && total > 0 {
                    btn.set_label("Update All Instant");
                    btn.set_tooltip_text(Some(
                        "All Lane 1 updates are currently skipped or pinned",
                    ));
                } else {
                    btn.set_label("Update All Instant");
                    btn.set_tooltip_text(Some(
                        "Install all ready Lane 1 updates without rebooting",
                    ));
                }
            }
            if let Some(held) = held_weak.upgrade() {
                if excluded_count > 0 {
                    held.set_label(&format!(
                        "{excluded_count} skipped or pinned item(s) excluded from batch update"
                    ));
                    held.set_visible(true);
                } else {
                    held.set_visible(false);
                }
            }
            if let Some(sf) = stats_weak.upgrade() {
                render_updates_stats(&sf, &snap, &p);
            }
        })
    };
    sync_lane1_controls();

    {
        let ctx_u = Rc::clone(ctx);
        let snap_u = Rc::clone(&snap);
        let pins_u = Rc::clone(&pins_state);
        update_instant_btn.connect_clicked(move |_| {
            let eligible = eligible_lane1_items(&snap_u.plan.lane1_live, &pins_u.borrow());
            if eligible.is_empty() {
                ctx_u.toast("No eligible Lane 1 updates (all items are skipped or pinned).");
                return;
            }
            run_lane1_instant_updates(&ctx_u, &eligible);
        });
    }

    let l1_list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    lane1_card.append(&l1_list_box);

    if snap.plan.lane1_live.is_empty() {
        l1_list_box.append(
            &gtk4::Label::builder()
                .label("All Lane 1 instant apps are up to date.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    } else {
        let l1_limit = Rc::new(Cell::new(LANE_PAGE_SIZE));
        populate_expandable_lane_list(
            ctx,
            &l1_list_box,
            &snap,
            &pins_state,
            true,
            &l1_limit,
            &sync_lane1_controls,
        );
    }
    body.append(&lane1_card);

    // ==================== LANE 2: System, Drivers & Firmware ====================
    let lane2_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .css_classes(["jx-panel"])
        .build();

    let l2_badge = gtk4::Label::builder()
        .label(format!("{} pending", snap.plan.lane2_offline_reboot.len()))
        .halign(gtk4::Align::Start)
        .css_classes(["boreal-lane-badge-reboot"])
        .build();
    lane2_card.append(&l2_badge);

    let l2_title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .build();
    l2_title_col.append(
        &gtk4::Label::builder()
            .label("Lane 2 · System, Drivers & Firmware — Applies on Next Restart")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build(),
    );
    l2_title_col.append(
        &gtk4::Label::builder()
            .label("Atomic whole-batch dnf5 offline upgrades, fwupd UEFI capsules, and Atomic OS image deployments.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    lane2_card.append(&l2_title_col);

    let has_lane2_items = !snap.plan.lane2_offline_reboot.is_empty();
    let has_lane2_rpms = snap.plan.lane2_offline_reboot.iter().any(|i| {
        i.source_kind == SourceKind::Rpm
            && !i.origin.eq_ignore_ascii_case("fwupd")
            && !i.canonical_id.starts_with("fwupd:")
    });
    let l2_actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let diff_btn = gtk4::Button::builder()
        .label("Review & Stage Offline")
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Center)
        .sensitive(has_lane2_items)
        .css_classes(if has_lane2_items {
            vec!["suggested-action"]
        } else {
            vec!["jx-btn-secondary"]
        })
        .tooltip_text(if has_lane2_items {
            "Review whole-batch offline transaction diff and stage upgrade for next restart"
        } else {
            "No Lane 2 offline updates pending"
        })
        .build();
    {
        let ctx_d = Rc::clone(ctx);
        let plan_c = snap.plan.clone();
        let advs_c = snap.advisories.clone();
        diff_btn.connect_clicked(move |_| {
            if plan_c.lane2_offline_reboot.is_empty() {
                return;
            }
            open_transaction_diff_dialog(&ctx_d, &plan_c, &advs_c);
        });
    }
    l2_actions.append(&diff_btn);

    if has_lane2_rpms {
        let live_rpm_btn = gtk4::Button::builder()
            .label("Apply Live Now…")
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .css_classes(["jx-btn-secondary"])
            .tooltip_text("Run sudo dnf5 upgrade -y immediately without staging an offline reboot")
            .build();
        let ctx_l = Rc::clone(ctx);
        let rpm_items: Vec<UpdateItem> = snap
            .plan
            .lane2_offline_reboot
            .iter()
            .filter(|i| {
                i.source_kind == SourceKind::Rpm
                    && !i.origin.eq_ignore_ascii_case("fwupd")
                    && !i.canonical_id.starts_with("fwupd:")
            })
            .cloned()
            .collect();
        let advs_l = snap.advisories.clone();
        live_rpm_btn.connect_clicked(move |_| {
            open_live_rpm_upgrade_dialog(&ctx_l, &rpm_items, &advs_l);
        });
        l2_actions.append(&live_rpm_btn);
    }

    if snap.offline_status.as_ref().is_some_and(|s| s.pending) {
        let cancel_offline_btn = gtk4::Button::builder()
            .label("Cancel Staged Update")
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .css_classes(["jx-btn-secondary"])
            .tooltip_text("Clear staged offline dnf5 upgrade via sudo dnf5 offline-upgrade clean")
            .build();
        let ctx_co = Rc::clone(ctx);
        let recheck_co = Rc::clone(&on_recheck);
        cancel_offline_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let sudo = ctx_co.sudo();
            let cw = Rc::downgrade(&ctx_co);
            let bw = btn.downgrade();
            let rc = Rc::clone(&recheck_co);
            ctx_co.spawn_bg(
                async move {
                    sudo.run_capture("dnf5", &["offline-upgrade", "clean"])
                        .await
                },
                move |res| {
                    if let Some(b) = bw.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(ctx) = cw.upgrade() {
                        match res {
                            Ok(_) => {
                                ctx.toast("Cleared staged offline update");
                                rc();
                            }
                            Err(crate::sudo_askpass::SudoCaptureError::Canceled) => {
                                ctx.toast("Canceled authentication");
                            }
                            Err(err) => ctx.toast(&format!("Could not clean staged update: {err}")),
                        }
                    }
                },
            );
        });
        l2_actions.append(&cancel_offline_btn);
    }

    lane2_card.append(&l2_actions);

    // Offline dnf5 staging status pill (compact, Start-aligned so it never stretches full width)
    if let Some(ref st) = snap.offline_status {
        let status_label = st.status.as_deref().unwrap_or("none");
        let status_txt = if st.pending {
            format!("Staged offline dnf5 update ready (status: {status_label})")
        } else {
            format!("dnf5 offline state: {status_label}")
        };
        let status_pill = build_pill(
            &status_txt,
            if st.pending {
                "pill-warn"
            } else {
                "pill-muted"
            },
            Some(&status_txt),
        );
        status_pill.set_halign(gtk4::Align::Start);
        status_pill.set_max_width_chars(64);
        lane2_card.append(&status_pill);
    }

    if !snap.plan.rpm_reboot_reasons.is_empty() {
        let reasons_sub = format!(
            "{} trigger(s) detected — all RPMs stay together to prevent partial-upgrade skew",
            snap.plan.rpm_reboot_reasons.len()
        );
        let reasons_exp = plain_expander_row(
            "Why Offline Reboot Is Required (Whole-Batch Atomic RPM Rule)",
            Some(&reasons_sub),
        );
        expander_row_icon(&reasons_exp, "boreal-reboot-symbolic");
        for r in snap.plan.rpm_reboot_reasons.iter().take(12) {
            let rr = plain_action_row(r, None);
            row_icon(&rr, "boreal-warning-symbolic");
            reasons_exp.add_row(&rr);
        }
        let rg = plain_pref_group("", None);
        rg.add(&reasons_exp);
        lane2_card.append(&rg);
    }

    // AC Power + TPM2 LUKS Pre-UEFI Firmware Checklist
    if let Some(ref gate) = snap.battery_gate {
        let show_gate =
            !snap.fw_updates.is_empty() || snap.plan.has_uefi_capsule || gate.tpm2_luks_detected;
        if show_gate {
            let fw_group = plain_pref_group(
                "Firmware & UEFI Capsule Pre-Flight Safety Gate (fwupd)",
                None,
            );
            fw_group.add(&contextual_notice_alert(
                ContextualNoticeKind::FirmwareUpdate,
            ));
            let power_sub = if gate.is_desktop_ac_sentinel {
                "Desktop / AC-only host (BatteryLevel=101 sentinel — firmware flashing permitted)"
                    .to_string()
            } else {
                format!(
                    "Battery {}% (threshold {}%, on_battery={:?})",
                    gate.battery_level, gate.battery_threshold, gate.on_battery
                )
            };
            let power_row = plain_action_row("AC Power & Battery Gate", Some(&power_sub));
            row_icon(&power_row, "boreal-gpu-symbolic");
            power_row.add_suffix(&build_pill(
                if gate.allowed {
                    "Gate Passed"
                } else {
                    "Blocked"
                },
                if gate.allowed {
                    "pill-safe"
                } else {
                    "pill-danger"
                },
                None,
            ));
            fw_group.add(&power_row);

            let tpm_sub = gate.tpm2_luks_advisory.as_deref().unwrap_or(
                "No TPM2+LUKS conflict detected; ensure backup recovery passphrase before UEFI BIOS flashes.",
            );
            let tpm_row = plain_action_row(
                "TPM2 / LUKS Disk Encryption Recovery Checklist",
                Some(tpm_sub),
            );
            row_icon(&tpm_row, "boreal-key-symbolic");
            tpm_row.add_suffix(&build_pill(
                if gate.tpm2_luks_detected {
                    "TPM2 + LUKS Detected"
                } else {
                    "Clear"
                },
                if gate.tpm2_luks_detected {
                    "pill-warn"
                } else {
                    "pill-safe"
                },
                None,
            ));
            fw_group.add(&tpm_row);
            lane2_card.append(&fw_group);
        }
    }

    // Atomic bootc / rpm-ostree Deployments Timeline when running on an Atomic Fedora host
    if snap.host_mode.is_atomic() {
        append_atomic_deployments_group(&lane2_card, &snap);
    }

    let l2_list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    lane2_card.append(&l2_list_box);

    if snap.plan.lane2_offline_reboot.is_empty() {
        l2_list_box.append(
            &gtk4::Label::builder()
                .label("No offline OS, driver, or firmware updates pending.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    } else {
        let l2_limit = Rc::new(Cell::new(LANE_PAGE_SIZE));
        populate_expandable_lane_list(
            ctx,
            &l2_list_box,
            &snap,
            &pins_state,
            false,
            &l2_limit,
            &sync_lane1_controls,
        );
    }

    body.append(&lane2_card);
}

fn append_atomic_deployments_group(container: &gtk4::Box, snap: &UpdatesSnapshot) {
    let atomic_group = plain_pref_group(
        &format!("Atomic OS Deployments ({:?})", snap.host_mode),
        None,
    );
    if let Some(ref st) = snap.atomic_status {
        for dep in &st.deployments {
            let mut tags = Vec::new();
            if dep.booted {
                tags.push("Booted");
            }
            if dep.staged {
                tags.push("Staged");
            }
            if dep.rollback {
                tags.push("Rollback");
            }
            if dep.pinned {
                tags.push("Pinned");
            }
            let title = dep.image_ref.as_deref().unwrap_or(&dep.id);
            let sub = format!(
                "Version: {} · Layered: {}",
                dep.version.as_deref().unwrap_or("unknown"),
                dep.layered_packages.len()
            );
            let row = plain_action_row(title, Some(&sub));
            row_icon(&row, "boreal-package-symbolic");
            if !tags.is_empty() {
                row.add_suffix(&build_pill(&tags.join(" · "), "pill-accent", None));
            }
            atomic_group.add(&row);
        }
    } else {
        {
            let r = plain_action_row(
                "No deployment metadata returned",
                Some("Check `bootc status` or `rpm-ostree status`."),
            );
            row_icon(&r, "boreal-info-symbolic");
            atomic_group.add(&r);
        }
    }
    container.append(&atomic_group);
}

fn populate_expandable_lane_list(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    snap: &Rc<UpdatesSnapshot>,
    pins_state: &Rc<RefCell<UpdatePinState>>,
    is_lane1: bool,
    limit_cell: &Rc<Cell<usize>>,
    on_pins_changed: &Rc<dyn Fn()>,
) {
    while let Some(ch) = container.first_child() {
        container.remove(&ch);
    }

    let items: &[UpdateItem] = if is_lane1 {
        &snap.plan.lane1_live
    } else {
        &snap.plan.lane2_offline_reboot
    };
    let limit = limit_cell.get();
    let group = plain_pref_group("", None);
    for item in items.iter().take(limit) {
        group.add(&build_update_item_row(
            ctx,
            item,
            snap,
            pins_state,
            on_pins_changed,
        ));
    }
    container.append(&group);

    if items.len() > limit {
        let remaining = items.len() - limit;
        let expand_btn = gtk4::Button::builder()
            .label(format!("+{remaining} more"))
            .halign(gtk4::Align::Start)
            .css_classes(["jx-btn-secondary"])
            .tooltip_text(format!(
                "Show all {} updates in this lane ({remaining} currently hidden)",
                items.len()
            ))
            .build();
        let ctx_e = Rc::clone(ctx);
        let container_weak = container.downgrade();
        let snap_e = Rc::clone(snap);
        let pins_e = Rc::clone(pins_state);
        let limit_e = Rc::clone(limit_cell);
        let on_pins_e = Rc::clone(on_pins_changed);
        let full_len = items.len();
        expand_btn.connect_clicked(move |_| {
            limit_e.set(full_len);
            if let Some(c) = container_weak.upgrade() {
                populate_expandable_lane_list(
                    &ctx_e, &c, &snap_e, &pins_e, is_lane1, &limit_e, &on_pins_e,
                );
            }
        });
        container.append(&expand_btn);
    }
}

fn build_update_item_row(
    ctx: &Rc<AppContext>,
    item: &UpdateItem,
    snap: &UpdatesSnapshot,
    pins_state: &Rc<RefCell<UpdatePinState>>,
    on_pins_changed: &Rc<dyn Fn()>,
) -> adw::ActionRow {
    let display_name = item_display_name(item, &snap.display_names);
    let evr_change = match &item.installed_evr {
        Some(old) if !old.is_empty() && !item.available_evr.is_empty() => {
            format!("{old} → {}", item.available_evr)
        }
        _ if !item.available_evr.is_empty() => item.available_evr.clone(),
        _ => "update available".to_string(),
    };
    let mut sub = format!("{} · {evr_change}", item.origin);
    if item.download_bytes > 0 {
        sub.push_str(&format!(" · {}", format_bytes(item.download_bytes)));
    }
    if !item.summary.is_empty() {
        sub.push_str(&format!(" — {}", item.summary));
    }

    let row = plain_action_row(&display_name, Some(&sub));
    let item_icon = item
        .categories
        .iter()
        .find_map(|c| boreal_core::bucket_for_category(c))
        .map(|b| category_bucket_icon(b.id))
        .unwrap_or(match item.source_kind {
            SourceKind::Flatpak => "boreal-package-symbolic",
            SourceKind::Homebrew => "boreal-terminal-symbolic",
            _ => "boreal-repo-symbolic",
        });
    row_icon(&row, item_icon);
    row.set_title_lines(2);
    row.set_subtitle_lines(2);

    // Compact CVE / Security suffixes: at most 1 CVE pill + optional `+N` badge with full tooltip
    let cves = collect_cves_for_item(item, &snap.advisories);
    if let Some((primary_cve, extra_badge, tooltip)) = format_security_pill(item.is_security, &cves)
    {
        let sec_pill = build_pill(&primary_cve, "pill-danger", Some(&tooltip));
        sec_pill.set_tooltip_text(Some(&tooltip));
        row.add_suffix(&sec_pill);
        if let Some(extra) = extra_badge {
            let extra_pill = build_pill(&extra, "pill-danger", Some(&tooltip));
            extra_pill.set_tooltip_text(Some(&tooltip));
            row.add_suffix(&extra_pill);
        }
    }

    // Skipped / Pinned visual badges (toggled live without rebuilding the full list)
    let is_skipped = pins_state.borrow().is_skipped(item);
    let is_pinned = pins_state.borrow().is_pinned(item);

    let skipped_pill = build_pill(
        "Skipped",
        "pill-muted",
        Some(&format!("Update skipped for {display_name}")),
    );
    skipped_pill.set_tooltip_text(Some("Skipped — excluded from Update All Instant"));
    skipped_pill.set_visible(is_skipped);
    row.add_suffix(&skipped_pill);

    let pinned_pill = build_pill(
        "Pinned",
        "pill-info",
        Some(&format!("Version pinned for {display_name}")),
    );
    pinned_pill.set_tooltip_text(Some("Pinned — excluded from Update All Instant"));
    pinned_pill.set_visible(is_pinned);
    row.add_suffix(&pinned_pill);

    let (src_lbl, src_css) = primary_source_badge(&item.origin);
    row.add_suffix(&build_pill(src_lbl, src_css, None));

    let pin_key = update_pin_key(item);

    // Per-app Skip <-> Unskip button
    let skip_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "caption"])
        .sensitive(pin_key.is_some())
        .build();
    apply_skip_btn_state(&skip_btn, &display_name, is_skipped);
    if let Some(key) = pin_key.clone() {
        let ctx_s = Rc::clone(ctx);
        let pins_s = Rc::clone(pins_state);
        let on_changed_s = Rc::clone(on_pins_changed);
        let pkg_s = item.pkg_name.clone();
        let ver_s = item.available_evr.clone();
        let name_s = display_name.clone();
        let pill_weak = skipped_pill.downgrade();
        let btn_weak = skip_btn.downgrade();
        let item_check = item.clone();
        skip_btn.connect_clicked(move |_| {
            let currently_skipped = pins_s.borrow().is_skipped(&item_check);
            toggle_update_pin(
                &ctx_s,
                &pins_s,
                &key,
                &pkg_s,
                &name_s,
                "skip_update",
                &ver_s,
                "Skipped from Updates view",
                !currently_skipped,
                pill_weak.clone(),
                btn_weak.clone(),
                Rc::clone(&on_changed_s),
            );
        });
    }

    // Per-app Pin <-> Unpin button
    let pin_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "caption"])
        .sensitive(pin_key.is_some())
        .build();
    apply_pin_btn_state(&pin_btn, &display_name, is_pinned);
    if let Some(key) = pin_key {
        let ctx_p = Rc::clone(ctx);
        let pins_p = Rc::clone(pins_state);
        let on_changed_p = Rc::clone(on_pins_changed);
        let pkg_p = item.pkg_name.clone();
        let ver_p = item
            .installed_evr
            .clone()
            .unwrap_or_else(|| item.available_evr.clone());
        let name_p = display_name.clone();
        let pill_weak = pinned_pill.downgrade();
        let btn_weak = pin_btn.downgrade();
        let item_check = item.clone();
        pin_btn.connect_clicked(move |_| {
            let currently_pinned = pins_p.borrow().is_pinned(&item_check);
            toggle_update_pin(
                &ctx_p,
                &pins_p,
                &key,
                &pkg_p,
                &name_p,
                "pin_version",
                &ver_p,
                "Pinned from Updates view",
                !currently_pinned,
                pill_weak.clone(),
                btn_weak.clone(),
                Rc::clone(&on_changed_p),
            );
        });
    }

    row.add_suffix(&skip_btn);
    row.add_suffix(&pin_btn);

    // Activatable row for items with a known canonical app ID
    if let Some(app_id) =
        resolve_detail_app_id(item, &snap.known_canonical_ids, &snap.pkg_to_canonical)
    {
        row.set_activatable(true);
        row.add_suffix(
            &gtk4::Image::builder()
                .icon_name("boreal-chevron-right-symbolic")
                .css_classes(["dim-label"])
                .build(),
        );
        let ctx_a = Rc::clone(ctx);
        row.connect_activated(move |_| open_app_detail(&ctx_a, &app_id));
    }

    row
}

fn apply_skip_btn_state(btn: &gtk4::Button, display_name: &str, skipped: bool) {
    let (label, tip) = if skipped {
        ("Unskip", format!("Unskip update for {display_name}"))
    } else {
        ("Skip", format!("Skip update for {display_name}"))
    };
    btn.set_label(label);
    btn.set_tooltip_text(Some(&tip));
    btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
}

fn apply_pin_btn_state(btn: &gtk4::Button, display_name: &str, pinned: bool) {
    let (label, tip) = if pinned {
        ("Unpin", format!("Unpin version of {display_name}"))
    } else {
        ("Pin", format!("Pin version of {display_name}"))
    };
    btn.set_label(label);
    btn.set_tooltip_text(Some(&tip));
    btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
}

#[allow(clippy::too_many_arguments)]
fn toggle_update_pin(
    ctx: &Rc<AppContext>,
    pins_state: &Rc<RefCell<UpdatePinState>>,
    key: &str,
    pkg_name: &str,
    display_name: &str,
    pref_kind: &'static str,
    val: &str,
    reason: &'static str,
    enable: bool,
    pill_weak: gtk4::glib::WeakRef<gtk4::Label>,
    btn_weak: gtk4::glib::WeakRef<gtk4::Button>,
    on_changed: Rc<dyn Fn()>,
) {
    let trimmed_key = key.trim();
    if trimmed_key.is_empty() {
        ctx.toast("Cannot save update preference: empty package key.");
        return;
    }

    if let Some(btn) = btn_weak.upgrade() {
        btn.set_sensitive(false);
    }

    let paths = ctx.paths.clone();
    let key_owned = trimmed_key.to_string();
    let pkg_owned = pkg_name.trim().to_string();
    let key_bg = key_owned.clone();
    let pkg_bg = pkg_owned.clone();
    let val_owned = val.to_string();
    let name_owned = display_name.to_string();
    let ctx_weak = Rc::downgrade(ctx);
    let pins_done = Rc::clone(pins_state);

    ctx.spawn_bg(
        async move {
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let db =
                    StateDb::open(&paths).map_err(|e| format!("Could not open state.db: {e}"))?;
                if enable {
                    let rec = UserPinRecord {
                        pin_id: 0,
                        target_kind: "app".to_string(),
                        target_key: key_bg.clone(),
                        pref_kind: pref_kind.to_string(),
                        pref_value: val_owned,
                        reason: reason.to_string(),
                        created_at: jiff::Timestamp::now().as_second(),
                        expires_at: None,
                    };
                    db.upsert_user_pin(&rec)
                        .map_err(|e| format!("Failed to save {pref_kind}: {e}"))?;
                } else {
                    db.remove_user_pin("app", &key_bg, pref_kind)
                        .map_err(|e| format!("Failed to remove {pref_kind}: {e}"))?;
                    if !pkg_bg.is_empty() && pkg_bg != key_bg {
                        let _ = db.remove_user_pin("app", &pkg_bg, pref_kind);
                    }
                    let _ = db.remove_user_pin("package", &key_bg, pref_kind);
                    if !pkg_bg.is_empty() {
                        let _ = db.remove_user_pin("package", &pkg_bg, pref_kind);
                    }
                }
                Ok(())
            })
            .await
            .unwrap_or_else(|e| Err(format!("Background preference write failed: {e}")))
        },
        move |res| {
            if let Some(btn) = btn_weak.upgrade() {
                btn.set_sensitive(true);
            }
            let Some(ctx) = ctx_weak.upgrade() else {
                return;
            };
            match res {
                Ok(()) => {
                    pins_done
                        .borrow_mut()
                        .set_state(pref_kind, &key_owned, &pkg_owned, enable);
                    if let Some(pill) = pill_weak.upgrade() {
                        pill.set_visible(enable);
                    }
                    if let Some(btn) = btn_weak.upgrade() {
                        if pref_kind == "skip_update" {
                            apply_skip_btn_state(&btn, &name_owned, enable);
                        } else {
                            apply_pin_btn_state(&btn, &name_owned, enable);
                        }
                    }
                    on_changed();
                    let msg = match (pref_kind, enable) {
                        ("skip_update", true) => format!("Skipped update for {name_owned}"),
                        ("skip_update", false) => format!("Unskipped update for {name_owned}"),
                        (_, true) => format!("Pinned version of {name_owned}"),
                        (_, false) => format!("Unpinned version of {name_owned}"),
                    };
                    ctx.toast(&msg);
                }
                Err(err) => ctx.toast(&err),
            }
        },
    );
}

fn update_pin_key(item: &UpdateItem) -> Option<String> {
    let cid = item.canonical_id.trim();
    if !cid.is_empty() {
        Some(cid.to_string())
    } else {
        let pkg = item.pkg_name.trim();
        if !pkg.is_empty() {
            Some(pkg.to_string())
        } else {
            None
        }
    }
}

fn matches_pin_set(set: &HashSet<String>, item: &UpdateItem) -> bool {
    let cid = item.canonical_id.trim().to_ascii_lowercase();
    if !cid.is_empty() && set.contains(&cid) {
        return true;
    }
    let pkg = item.pkg_name.trim().to_ascii_lowercase();
    !pkg.is_empty() && set.contains(&pkg)
}

fn eligible_lane1_items(items: &[UpdateItem], pins: &UpdatePinState) -> Vec<UpdateItem> {
    items
        .iter()
        .filter(|item| !pins.is_excluded(item))
        .cloned()
        .collect()
}

fn item_display_name(item: &UpdateItem, display_names: &HashMap<String, String>) -> String {
    if let Some(name) = display_names.get(&item.canonical_id)
        && !name.trim().is_empty()
    {
        return name.clone();
    }
    if !item.pkg_name.trim().is_empty() {
        item.pkg_name.clone()
    } else {
        item.canonical_id.clone()
    }
}

fn resolve_detail_app_id(
    item: &UpdateItem,
    known_canonical_ids: &HashSet<String>,
    pkg_to_canonical: &HashMap<String, String>,
) -> Option<String> {
    let cid = item.canonical_id.trim();
    if cid.starts_with("fwupd:") || item.origin.eq_ignore_ascii_case("fwupd") {
        return None;
    }
    if !cid.is_empty() && known_canonical_ids.contains(cid) {
        return Some(cid.to_string());
    }
    if let Some(mapped) = pkg_to_canonical.get(&item.pkg_name.to_ascii_lowercase()) {
        return Some(mapped.clone());
    }
    if item.source_kind == SourceKind::Flatpak && !cid.is_empty() {
        return Some(cid.to_string());
    }
    None
}

fn collect_cves_for_item(item: &UpdateItem, advisories: &[AdvisoryRecord]) -> Vec<String> {
    let mut unique = BTreeSet::new();
    for adv in advisories {
        if item.advisory_ids.contains(&adv.advisory_id) {
            for cve in &adv.cve_ids {
                let trimmed = cve.trim();
                if !trimmed.is_empty() {
                    unique.insert(trimmed.to_string());
                }
            }
        }
    }
    unique.into_iter().collect()
}

/// Format compact CVE suffix pills: at most 1 CVE label + optional `+N` overflow badge,
/// with the full CVE list preserved in the tooltip.
fn format_security_pill(
    is_security: bool,
    cves: &[String],
) -> Option<(String, Option<String>, String)> {
    if !is_security && cves.is_empty() {
        return None;
    }
    if cves.is_empty() {
        return Some(("Security".to_string(), None, "Security update".to_string()));
    }
    if cves.len() == 1 {
        let cve = cves[0].clone();
        return Some((cve.clone(), None, format!("Security update fixing {cve}")));
    }
    let primary = cves[0].clone();
    let extra = format!("+{}", cves.len() - 1);
    let tooltip = format!(
        "Security update fixing {} CVEs: {}",
        cves.len(),
        cves.join(", ")
    );
    Some((primary, Some(extra), tooltip))
}

fn run_lane1_instant_updates(ctx: &Rc<AppContext>, items: &[UpdateItem]) {
    if items.is_empty() {
        return;
    }
    let total_dl: u64 = items.iter().map(|i| i.download_bytes).sum();
    let total_inst: i64 = items.iter().map(|i| i.install_bytes as i64).sum();
    let diff_items: Vec<TxDiffItem> = items
        .iter()
        .map(|i| TxDiffItem {
            section: TxDiffSection::Replacing,
            name: format!("{} ({})", i.pkg_name, i.arch),
            detail: format!(
                "{} → {} · {} ({})",
                i.installed_evr.as_deref().unwrap_or("installed"),
                i.available_evr,
                i.origin,
                i.scope.as_str()
            ),
            download_bytes: i.download_bytes,
            disk_delta_bytes: i.install_bytes as i64,
        })
        .collect();

    let spec = TxPreviewSpec {
        title: format!("Lane 1 Instant Updates ({} App(s))", items.len()),
        subtitle: "Zero-reboot updates for Flatpaks, AppImages, and user-space apps.".to_string(),
        action: TxActionKind::Lane1Updates {
            items: items.to_vec(),
        },
        items: diff_items,
        total_download_bytes: total_dl,
        net_disk_delta_bytes: total_inst,
        supports_recommends_toggle: false,
        initial_include_recommends: true,
        primary_button_label: "Update All Instant".to_string(),
        destructive: false,
    };
    open_tx_dialog(ctx, spec);
}

fn open_transaction_diff_dialog(
    ctx: &Rc<AppContext>,
    plan: &TwoLanePlan,
    advisories: &[AdvisoryRecord],
) {
    if plan.lane2_offline_reboot.is_empty() {
        return;
    }
    let total_dl: u64 = plan
        .lane2_offline_reboot
        .iter()
        .map(|i| i.download_bytes)
        .sum();
    let total_inst: i64 = plan
        .lane2_offline_reboot
        .iter()
        .map(|i| i.install_bytes as i64)
        .sum();

    let diff_items: Vec<TxDiffItem> = plan
        .lane2_offline_reboot
        .iter()
        .map(|item| {
            let adv_note = advisories
                .iter()
                .find(|a| item.advisory_ids.contains(&a.advisory_id))
                .map(|a| format!(" · {}", a.advisory_id))
                .unwrap_or_default();
            TxDiffItem {
                section: TxDiffSection::Replacing,
                name: format!("{} ({})", item.pkg_name, item.arch),
                detail: format!(
                    "{} → {} · {}{adv_note}",
                    item.installed_evr.as_deref().unwrap_or("installed"),
                    item.available_evr,
                    item.origin
                ),
                download_bytes: item.download_bytes,
                disk_delta_bytes: item.install_bytes as i64,
            }
        })
        .collect();

    let spec = TxPreviewSpec {
        title: "Lane 2 Transaction Diff & Offline Stage".to_string(),
        subtitle:
            "Atomic whole-batch RPM, driver & firmware updates applied safely on next restart."
                .to_string(),
        action: TxActionKind::Lane2Updates { plan: plan.clone() },
        items: diff_items,
        total_download_bytes: total_dl,
        net_disk_delta_bytes: total_inst,
        supports_recommends_toggle: true,
        initial_include_recommends: true,
        primary_button_label: "Stage Offline Update".to_string(),
        destructive: false,
    };
    open_tx_dialog(ctx, spec);
}

fn open_live_rpm_upgrade_dialog(
    ctx: &Rc<AppContext>,
    rpm_items: &[UpdateItem],
    advisories: &[AdvisoryRecord],
) {
    if rpm_items.is_empty() {
        return;
    }
    let total_dl: u64 = rpm_items.iter().map(|i| i.download_bytes).sum();
    let total_inst: i64 = rpm_items.iter().map(|i| i.install_bytes as i64).sum();
    let diff_items: Vec<TxDiffItem> = rpm_items
        .iter()
        .map(|item| {
            let adv_note = advisories
                .iter()
                .find(|a| item.advisory_ids.contains(&a.advisory_id))
                .map(|a| format!(" · {}", a.advisory_id))
                .unwrap_or_default();
            TxDiffItem {
                section: TxDiffSection::Replacing,
                name: format!("{} ({})", item.pkg_name, item.arch),
                detail: format!(
                    "{} → {} · {}{adv_note}",
                    item.installed_evr.as_deref().unwrap_or("installed"),
                    item.available_evr,
                    item.origin
                ),
                download_bytes: item.download_bytes,
                disk_delta_bytes: item.install_bytes as i64,
            }
        })
        .collect();

    let spec = TxPreviewSpec {
        title: format!("Live RPM System Upgrade ({} Package(s))", rpm_items.len()),
        subtitle:
            "Apply Fedora RPM updates online immediately via sudo dnf5 upgrade (reboot afterward if kernel/systemd/drivers changed)."
                .to_string(),
        action: TxActionKind::RpmUpgradeLive {
            items: rpm_items.to_vec(),
        },
        items: diff_items,
        total_download_bytes: total_dl,
        net_disk_delta_bytes: total_inst,
        supports_recommends_toggle: true,
        initial_include_recommends: true,
        primary_button_label: "Apply Live Upgrade".to_string(),
        destructive: false,
    };
    open_tx_dialog(ctx, spec);
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::InstallScope;

    fn sample_update(cid: &str, pkg: &str, kind: SourceKind) -> UpdateItem {
        UpdateItem {
            canonical_id: cid.to_string(),
            pkg_name: pkg.to_string(),
            arch: "x86_64".to_string(),
            source_kind: kind,
            origin: if kind == SourceKind::Flatpak {
                "flathub".to_string()
            } else {
                "updates".to_string()
            },
            scope: InstallScope::System,
            installed_evr: Some("1.0".to_string()),
            available_evr: "1.1".to_string(),
            download_bytes: 4096,
            install_bytes: 8192,
            is_security: false,
            advisory_ids: Vec::new(),
            requires_reboot_hint: false,
            provides_shared_libs: false,
            summary: String::new(),
            categories: Vec::new(),
        }
    }

    #[test]
    fn eligible_lane1_excludes_skipped_and_pinned_items() {
        let items = vec![
            sample_update(
                "org.mozilla.firefox",
                "org.mozilla.firefox",
                SourceKind::Flatpak,
            ),
            sample_update("org.gimp.GIMP", "org.gimp.GIMP", SourceKind::Flatpak),
            sample_update(
                "com.obsproject.Studio",
                "com.obsproject.Studio",
                SourceKind::Flatpak,
            ),
        ];

        let mut pins = UpdatePinState::default();
        pins.set_state(
            "skip_update",
            "org.mozilla.firefox",
            "org.mozilla.firefox",
            true,
        );
        pins.set_state("pin_version", "org.gimp.GIMP", "org.gimp.GIMP", true);

        let eligible = eligible_lane1_items(&items, &pins);
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].canonical_id, "com.obsproject.Studio");

        // Unskipping brings Firefox back into the eligible batch
        pins.set_state(
            "skip_update",
            "org.mozilla.firefox",
            "org.mozilla.firefox",
            false,
        );
        let eligible_after = eligible_lane1_items(&items, &pins);
        assert_eq!(eligible_after.len(), 2);
    }

    #[test]
    fn empty_package_keys_are_rejected_for_pins() {
        let empty = sample_update("   ", "", SourceKind::Rpm);
        assert_eq!(update_pin_key(&empty), None);

        let pkg_only = sample_update("", "ripgrep", SourceKind::Rpm);
        assert_eq!(update_pin_key(&pkg_only), Some("ripgrep".to_string()));
    }

    #[test]
    fn merge_update_candidates_uses_live_dnf5_even_when_catalog_has_partial_rpms() {
        let cat_rpm = sample_update("org.mozilla.firefox", "firefox", SourceKind::Rpm);
        let live_rpm_1 = sample_update("rpm:firefox", "firefox", SourceKind::Rpm);
        let live_rpm_2 = sample_update("rpm:kernel-core", "kernel-core", SourceKind::Rpm);

        let merged = merge_update_candidates(
            vec![cat_rpm],
            Some(Vec::new()),
            Some(vec![live_rpm_1, live_rpm_2]),
            &[],
            &HashMap::new(),
            true,
        );
        assert_eq!(merged.len(), 2);
        // Live firefox RPM inherits the catalog canonical_id while kernel-core is also included!
        let ff = merged
            .iter()
            .find(|i| i.pkg_name == "firefox")
            .expect("firefox");
        assert_eq!(ff.canonical_id, "org.mozilla.firefox");
        assert!(merged.iter().any(|i| i.pkg_name == "kernel-core"));
    }

    #[test]
    fn format_security_pill_caps_at_one_cve_plus_overflow_badge() {
        assert_eq!(format_security_pill(false, &[]), None);
        assert_eq!(
            format_security_pill(true, &[]),
            Some(("Security".to_string(), None, "Security update".to_string()))
        );
        let one = vec!["CVE-2026-0001".to_string()];
        assert_eq!(
            format_security_pill(true, &one),
            Some((
                "CVE-2026-0001".to_string(),
                None,
                "Security update fixing CVE-2026-0001".to_string()
            ))
        );
        let many = vec![
            "CVE-2026-0001".to_string(),
            "CVE-2026-0002".to_string(),
            "CVE-2026-0003".to_string(),
        ];
        let (primary, extra, tip) = format_security_pill(true, &many).expect("pill");
        assert_eq!(primary, "CVE-2026-0001");
        assert_eq!(extra.as_deref(), Some("+2"));
        assert!(tip.contains("CVE-2026-0001"));
        assert!(tip.contains("CVE-2026-0002"));
        assert!(tip.contains("CVE-2026-0003"));
    }

    #[test]
    fn resolve_detail_app_id_excludes_fwupd_and_accepts_known_or_flatpak() {
        let mut known = HashSet::new();
        known.insert("org.mozilla.firefox".to_string());
        let mut pkg_map = HashMap::new();
        pkg_map.insert("firefox".to_string(), "org.mozilla.firefox".to_string());

        let fw = sample_update("fwupd:dev1", "System Firmware", SourceKind::RpmOstree);
        assert_eq!(resolve_detail_app_id(&fw, &known, &pkg_map), None);

        let rpm_mapped = sample_update("rpm:firefox", "firefox", SourceKind::Rpm);
        assert_eq!(
            resolve_detail_app_id(&rpm_mapped, &known, &pkg_map),
            Some("org.mozilla.firefox".to_string())
        );

        let unknown_rpm = sample_update("rpm:glibc", "glibc", SourceKind::Rpm);
        assert_eq!(resolve_detail_app_id(&unknown_rpm, &known, &pkg_map), None);

        let live_fp = sample_update(
            "com.obsproject.Studio",
            "com.obsproject.Studio",
            SourceKind::Flatpak,
        );
        assert_eq!(
            resolve_detail_app_id(&live_fp, &known, &pkg_map),
            Some("com.obsproject.Studio".to_string())
        );
    }

    #[test]
    fn load_pin_state_from_state_db_reads_active_skips_and_pins() {
        let root = std::env::temp_dir().join(format!(
            "boreal-gui-updates-pins-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = BorealPaths::from_root(&root);
        let now = jiff::Timestamp::now().as_second();

        {
            let db = StateDb::open(&paths).expect("open state db");
            db.upsert_user_pin(&UserPinRecord {
                pin_id: 0,
                target_kind: "app".to_string(),
                target_key: "org.mozilla.firefox".to_string(),
                pref_kind: "skip_update".to_string(),
                pref_value: "138.0".to_string(),
                reason: "test skip".to_string(),
                created_at: now,
                expires_at: None,
            })
            .expect("insert skip");
            db.upsert_user_pin(&UserPinRecord {
                pin_id: 0,
                target_kind: "app".to_string(),
                target_key: "org.gimp.GIMP".to_string(),
                pref_kind: "pin_version".to_string(),
                pref_value: "3.0".to_string(),
                reason: "test pin".to_string(),
                created_at: now,
                expires_at: None,
            })
            .expect("insert pin");
            db.upsert_user_pin(&UserPinRecord {
                pin_id: 0,
                target_kind: "app".to_string(),
                target_key: "org.expired.App".to_string(),
                pref_kind: "skip_update".to_string(),
                pref_value: "1.0".to_string(),
                reason: "expired".to_string(),
                created_at: now - 100,
                expires_at: Some(now - 10),
            })
            .expect("insert expired");
        }

        let loaded = load_pin_state_from_db(&paths).expect("load pins");
        let _ = std::fs::remove_dir_all(&root);

        let ff = sample_update(
            "org.mozilla.firefox",
            "org.mozilla.firefox",
            SourceKind::Flatpak,
        );
        let gimp = sample_update("org.gimp.GIMP", "org.gimp.GIMP", SourceKind::Flatpak);
        let expired = sample_update("org.expired.App", "org.expired.App", SourceKind::Flatpak);

        assert!(loaded.is_skipped(&ff));
        assert!(!loaded.is_pinned(&ff));
        assert!(loaded.is_pinned(&gimp));
        assert!(!loaded.is_skipped(&gimp));
        assert!(!loaded.is_skipped(&expired));
    }
}
