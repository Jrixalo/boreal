//! Two-Lane Updates View:
//! - Lane 1 (Ready Now — Zero Reboot): `[Update All Instant]`, inline changelogs/CVEs, per-app `Skip`/`Pin`
//! - Lane 2 (System, Drivers & Firmware — Applies on Next Restart): atomic `dnf5 offline` batch,
//!   `fwupd` UEFI capsules (with AC Power + TPM2 LUKS checklist), or Atomic `bootc`/`rpm-ostree`
//!   deployments + `[Review Transaction Diff]` dialog.

use crate::daemon_client::DaemonClient;
use crate::state::{AppContext, primary_source_badge};
use crate::views::fixit::open_fixit_hub_dialog;
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::build_pill;
use boreal_backends::{
    AtomicBackend, CatalogBackend, Dnf5Backend, FirmwareBackend, FirmwareBatteryGate,
    FirmwareUpdate, FlatpakBackend, FwupdBackend, HostProbe, OfflineStatus, OsDeploymentBackend,
    OsDeploymentStatus, TwoLaneClassifier, TwoLanePlan, UpdateItem,
};
use boreal_core::{AdvisoryRecord, HostMode, SourceKind, StateDb, UserPinRecord};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

struct UpdatesSnapshot {
    plan: TwoLanePlan,
    advisories: Vec<AdvisoryRecord>,
    fw_updates: Vec<FirmwareUpdate>,
    battery_gate: Option<FirmwareBatteryGate>,
    offline_status: Option<OfflineStatus>,
    atomic_status: Option<OsDeploymentStatus>,
    host_mode: HostMode,
}

/// Build the Two-Lane Updates page.
pub fn build_updates_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();

    let hdr_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(
        &gtk4::Label::builder()
            .label("Software & System Updates")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    let sub_lbl = gtk4::Label::builder()
        .label("Two-Lane Update Engine — Instant app updates separated cleanly from atomic offline OS & firmware updates.")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    title_col.append(&sub_lbl);
    hdr_row.append(&title_col);

    let fixit_btn = gtk4::Button::builder()
        .label("Fix-It")
        .tooltip_text("Open Fix-It Recovery Assistant for update conflicts, disk space, GPG keys, or broken COPR repos")
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_f = Rc::clone(ctx);
        fixit_btn.connect_clicked(move |_| open_fixit_hub_dialog(&ctx_f));
    }
    hdr_row.append(&fixit_btn);

    let refresh_btn = gtk4::Button::builder()
        .label("Check Updates")
        .icon_name("view-refresh-symbolic")
        .valign(gtk4::Align::Center)
        .build();
    hdr_row.append(&refresh_btn);
    outer.append(&hdr_row);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(18)
        .build();
    outer.append(&body);

    let load_updates: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let body = body.clone();
        let refresh_btn = refresh_btn.clone();

        Rc::new(move || {
            while let Some(ch) = body.first_child() {
                body.remove(&ch);
            }
            let spinner_row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(10)
                .halign(gtk4::Align::Center)
                .margin_top(24)
                .build();
            let sp = gtk4::Spinner::builder().spinning(true).build();
            spinner_row.append(&sp);
            spinner_row.append(&gtk4::Label::new(Some(
                "Checking Flatpak, DNF5, fwupd & Atomic OS deployments…",
            )));
            body.append(&spinner_row);
            refresh_btn.set_sensitive(false);

            // Seed catalog advisories & cached updatable apps on main thread first
            let (catalog_advisories, catalog_updates) = read_catalog_updates(&ctx);
            let ctx_weak = Rc::downgrade(&ctx);
            let body_weak = body.downgrade();
            let btn_weak = refresh_btn.downgrade();

            ctx.spawn_bg(
                async move {
                    let host = match DaemonClient::get_host_profile_if_running().await {
                        Some(profile) => profile,
                        None => HostProbe::detect().await,
                    };

                    // Live fwupd firmware updates + battery/TPM2 gate
                    let mut fw_updates = Vec::new();
                    let mut battery_gate = None;
                    if host.has_fwupd {
                        let fw = FwupdBackend::new();
                        battery_gate = fw.battery_gate().await.ok();
                        fw_updates = fw.list_updates().await.unwrap_or_default();
                    }

                    // Live DNF5 offline status (ephemeral session!)
                    let mut offline_status = None;
                    let mut staged_pending = false;
                    if host.has_dnf5daemon && host.mode == HostMode::MutableFedora {
                        let dnf = Dnf5Backend::new();
                        if let Ok(st) = dnf.offline_status().await {
                            staged_pending = st.pending;
                            offline_status = Some(st);
                        }
                    }

                    // Atomic OS deployments if running Silverblue/Kinoite/bootc/Universal Blue
                    let atomic_status = if host.mode != HostMode::MutableFedora {
                        let prefer_bootc =
                            matches!(host.mode, HostMode::AtomicBootc | HostMode::UniversalBlue);
                        AtomicBackend::new(prefer_bootc).status().await.ok()
                    } else {
                        None
                    };

                    // Prefer already-running `boreald` Two-Lane plan, else compute locally!
                    let plan = if let Some(daemon_plan) =
                        DaemonClient::get_update_plan_if_running().await
                    {
                        daemon_plan
                    } else {
                        let mut items = catalog_updates;
                        if host.has_flatpak
                            && let Ok(fp_updates) = FlatpakBackend::new().list_updates().await
                        {
                            for u in fp_updates {
                                if !items.iter().any(|existing| {
                                    existing.pkg_name == u.pkg_name
                                        && existing.source_kind == SourceKind::Flatpak
                                }) {
                                    items.push(u);
                                }
                            }
                        }
                        if host.has_dnf5daemon
                            && host.mode == HostMode::MutableFedora
                            && items.iter().all(|i| i.source_kind != SourceKind::Rpm)
                            && let Ok(rpm_up) = Dnf5Backend::new().list_upgrades().await
                        {
                            items.extend(rpm_up);
                        }
                        let tpm2_luks = battery_gate
                            .as_ref()
                            .map(|g| g.tpm2_luks_detected)
                            .unwrap_or(false);
                        TwoLaneClassifier::new().classify_with_firmware(
                            &items,
                            &fw_updates,
                            staged_pending,
                            tpm2_luks,
                        )
                    };

                    UpdatesSnapshot {
                        plan,
                        advisories: catalog_advisories,
                        fw_updates,
                        battery_gate,
                        offline_status,
                        atomic_status,
                        host_mode: host.mode,
                    }
                },
                move |snap| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(body)) = (ctx_weak.upgrade(), body_weak.upgrade()) else {
                        return;
                    };
                    let total_count =
                        snap.plan.lane1_live.len() + snap.plan.lane2_offline_reboot.len();
                    ctx.set_updates_badge(total_count);
                    render_updates_snapshot(&ctx, &body, snap);
                },
            );
        })
    };

    {
        let load = Rc::clone(&load_updates);
        refresh_btn.connect_clicked(move |_| load());
    }
    load_updates();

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

fn read_catalog_updates(ctx: &Rc<AppContext>) -> (Vec<AdvisoryRecord>, Vec<UpdateItem>) {
    let mut advisories = Vec::new();
    let mut items = Vec::new();
    if let Some(db) = ctx.catalog.borrow().as_ref() {
        advisories = db.list_advisories(true).unwrap_or_default();
        if let Ok(apps) = db.list_updatable_apps() {
            for app in apps {
                if let Ok(pkgs) = db.get_packages_for_app(app.app_id) {
                    for p in pkgs.into_iter().filter(|p| p.has_update) {
                        let matching_advs: Vec<String> = advisories
                            .iter()
                            .filter(|a| a.packages.iter().any(|ap| ap.pkg_name == p.pkg_name))
                            .map(|a| a.advisory_id.clone())
                            .collect();
                        items.push(UpdateItem {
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
                                p.summary
                            },
                        });
                    }
                }
            }
        }
    }
    (advisories, items)
}

fn render_updates_snapshot(ctx: &Rc<AppContext>, body: &gtk4::Box, snap: UpdatesSnapshot) {
    while let Some(ch) = body.first_child() {
        body.remove(&ch);
    }

    // Staged offline invalidation warning banner (`dnf5#2997`)
    if let Some(ref warn) = snap.plan.invalidation_warning {
        let banner = adw::Banner::builder().title(warn).revealed(true).build();
        body.append(&banner);
    }

    // ==================== LANE 1: Ready Now — Zero Reboot ====================
    let lane1_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .css_classes(["boreal-section-card"])
        .build();

    let l1_hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let l1_title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let l1_top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    l1_top.append(
        &gtk4::Label::builder()
            .label("Lane 1 · Ready Now — Zero Reboot")
            .xalign(0.0)
            .css_classes(["title-3"])
            .build(),
    );
    l1_top.append(
        &gtk4::Label::builder()
            .label(format!("{} ready", snap.plan.lane1_live.len()))
            .css_classes(["boreal-lane-badge-live"])
            .valign(gtk4::Align::Center)
            .build(),
    );
    l1_title_col.append(&l1_top);
    l1_title_col.append(
        &gtk4::Label::builder()
            .label("Flatpaks, AppImages, Homebrew, live peripheral firmware, and clean whole-batch non-core RPMs.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    l1_hdr.append(&l1_title_col);

    let update_instant_btn = gtk4::Button::builder()
        .label("Update All Instant")
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .sensitive(!snap.plan.lane1_live.is_empty())
        .build();
    {
        let ctx_u = Rc::clone(ctx);
        let l1_items = snap.plan.lane1_live.clone();
        update_instant_btn.connect_clicked(move |_| run_lane1_instant_updates(&ctx_u, &l1_items));
    }
    l1_hdr.append(&update_instant_btn);
    lane1_card.append(&l1_hdr);

    if snap.plan.lane1_live.is_empty() {
        lane1_card.append(
            &gtk4::Label::builder()
                .label("All Lane 1 instant apps are up to date.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    } else {
        let g1 = adw::PreferencesGroup::new();
        for item in &snap.plan.lane1_live {
            g1.add(&build_update_item_row(ctx, item, &snap.advisories));
        }
        lane1_card.append(&g1);
    }
    body.append(&lane1_card);

    // ==================== LANE 2: System, Drivers & Firmware ====================
    let lane2_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .css_classes(["boreal-section-card"])
        .build();

    let l2_hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let l2_title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let l2_top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    l2_top.append(
        &gtk4::Label::builder()
            .label("Lane 2 · System, Drivers & Firmware — Applies on Next Restart")
            .xalign(0.0)
            .css_classes(["title-3"])
            .build(),
    );
    l2_top.append(
        &gtk4::Label::builder()
            .label(format!("{} pending", snap.plan.lane2_offline_reboot.len()))
            .css_classes(["boreal-lane-badge-reboot"])
            .valign(gtk4::Align::Center)
            .build(),
    );
    l2_title_col.append(&l2_top);
    l2_title_col.append(
        &gtk4::Label::builder()
            .label("Atomic whole-batch dnf5 offline upgrades, fwupd UEFI capsules, and Atomic OS image deployments.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    l2_hdr.append(&l2_title_col);

    let diff_btn = gtk4::Button::builder()
        .label("Review Transaction Diff")
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_d = Rc::clone(ctx);
        let plan_c = snap.plan.clone();
        let advs_c = snap.advisories.clone();
        diff_btn.connect_clicked(move |_| open_transaction_diff_dialog(&ctx_d, &plan_c, &advs_c));
    }
    l2_hdr.append(&diff_btn);
    lane2_card.append(&l2_hdr);

    // Offline dnf5 staging status & reboot trigger reasons
    if let Some(ref st) = snap.offline_status {
        let status_label = st.status.as_deref().unwrap_or("none");
        let status_txt = if st.pending {
            format!("Staged offline dnf5 update ready (status: {status_label})")
        } else {
            format!("dnf5 offline state: {status_label}")
        };
        lane2_card.append(&build_pill(
            &status_txt,
            if st.pending {
                "pill-warn"
            } else {
                "pill-muted"
            },
            None,
        ));
    }

    if !snap.plan.rpm_reboot_reasons.is_empty() {
        let reasons_exp = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Why Offline Reboot Is Required (Whole-Batch Atomic RPM Rule)")
            .subtitle(format!(
                "{} trigger(s) detected — all RPMs stay together to prevent partial-upgrade skew",
                snap.plan.rpm_reboot_reasons.len()
            ))
            .build();
        for r in snap.plan.rpm_reboot_reasons.iter().take(12) {
            reasons_exp.add_row(&adw::ActionRow::builder().use_markup(false).title(r).build());
        }
        let rg = adw::PreferencesGroup::new();
        rg.add(&reasons_exp);
        lane2_card.append(&rg);
    }

    // AC Power + TPM2 LUKS Pre-UEFI Firmware Checklist
    if let Some(ref gate) = snap.battery_gate {
        let show_gate =
            !snap.fw_updates.is_empty() || snap.plan.has_uefi_capsule || gate.tpm2_luks_detected;
        if show_gate {
            let fw_group = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(
                    "Firmware & UEFI Capsule Pre-Flight Safety Gate (fwupd)",
                ))
                .build();
            let power_sub = if gate.is_desktop_ac_sentinel {
                "Desktop / AC-only host (BatteryLevel=101 sentinel — firmware flashing permitted)"
                    .to_string()
            } else {
                format!(
                    "Battery {}% (threshold {}%, on_battery={:?})",
                    gate.battery_level, gate.battery_threshold, gate.on_battery
                )
            };
            let power_row = adw::ActionRow::builder()
                .use_markup(false)
                .title("AC Power & Battery Gate")
                .subtitle(&power_sub)
                .build();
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

            let tpm_row = adw::ActionRow::builder().use_markup(false)
                .title("TPM2 / LUKS Disk Encryption Recovery Checklist")
                .subtitle(
                    gate.tpm2_luks_advisory.as_deref().unwrap_or(
                        "No TPM2+LUKS conflict detected; ensure backup recovery passphrase before UEFI BIOS flashes.",
                    ),
                )
                .build();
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
    if snap.host_mode != HostMode::MutableFedora {
        let atomic_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text(&format!(
                "Atomic OS Deployments ({:?})",
                snap.host_mode
            )))
            .build();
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
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(dep.image_ref.as_deref().unwrap_or(&dep.id))
                    .subtitle(format!(
                        "Version: {} · Layered: {}",
                        dep.version.as_deref().unwrap_or("unknown"),
                        dep.layered_packages.len()
                    ))
                    .build();
                if !tags.is_empty() {
                    row.add_suffix(&build_pill(&tags.join(" · "), "pill-accent", None));
                }
                atomic_group.add(&row);
            }
        } else {
            atomic_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("No deployment metadata returned")
                    .subtitle("Check `bootc status` or `rpm-ostree status`.")
                    .build(),
            );
        }
        lane2_card.append(&atomic_group);
    }

    if snap.plan.lane2_offline_reboot.is_empty() {
        lane2_card.append(
            &gtk4::Label::builder()
                .label("No offline OS, driver, or firmware updates pending.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    } else {
        let g2 = adw::PreferencesGroup::new();
        for item in snap.plan.lane2_offline_reboot.iter().take(60) {
            g2.add(&build_update_item_row(ctx, item, &snap.advisories));
        }
        lane2_card.append(&g2);
    }

    body.append(&lane2_card);
}

fn build_update_item_row(
    ctx: &Rc<AppContext>,
    item: &UpdateItem,
    advisories: &[AdvisoryRecord],
) -> adw::ActionRow {
    let evr_change = match &item.installed_evr {
        Some(old) if !old.is_empty() => format!("{old} -> {}", item.available_evr),
        _ => item.available_evr.clone(),
    };
    let mut sub = format!("{} · {}", item.origin, evr_change);
    if !item.summary.is_empty() {
        sub.push_str(&format!(" — {}", item.summary));
    }

    // Inline CVE / Advisory tags
    let cves: Vec<String> = advisories
        .iter()
        .filter(|a| item.advisory_ids.contains(&a.advisory_id))
        .flat_map(|a| a.cve_ids.iter().cloned())
        .take(3)
        .collect();

    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&item.pkg_name)
        .subtitle(&sub)
        .build();

    if item.is_security {
        let label = if cves.is_empty() {
            "Security".to_string()
        } else {
            cves.join(", ")
        };
        row.add_suffix(&build_pill(&label, "pill-danger", Some("Security update")));
    }

    let (src_lbl, src_css) = primary_source_badge(&item.origin);
    row.add_suffix(&build_pill(src_lbl, src_css, None));

    // Per-app Skip & Pin actions persisted to StateDb::user_pins
    let skip_btn = gtk4::Button::builder()
        .label("Skip")
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "caption"])
        .build();
    {
        let ctx_s = Rc::clone(ctx);
        let key = item.canonical_id.clone();
        let ver = item.available_evr.clone();
        skip_btn.connect_clicked(move |_| {
            save_update_pin(
                &ctx_s,
                &key,
                "skip_update",
                &ver,
                "Skipped from Updates view",
            );
        });
    }
    let pin_btn = gtk4::Button::builder()
        .label("Pin")
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "caption"])
        .build();
    {
        let ctx_p = Rc::clone(ctx);
        let key = item.canonical_id.clone();
        let ver = item
            .installed_evr
            .clone()
            .unwrap_or_else(|| item.available_evr.clone());
        pin_btn.connect_clicked(move |_| {
            save_update_pin(
                &ctx_p,
                &key,
                "pin_version",
                &ver,
                "Pinned from Updates view",
            );
        });
    }

    row.add_suffix(&skip_btn);
    row.add_suffix(&pin_btn);
    row
}

fn save_update_pin(ctx: &Rc<AppContext>, key: &str, pref_kind: &str, val: &str, reason: &str) {
    match StateDb::open(&ctx.paths) {
        Ok(db) => {
            let rec = UserPinRecord {
                pin_id: 0,
                target_kind: "app".to_string(),
                target_key: key.to_string(),
                pref_kind: pref_kind.to_string(),
                pref_value: val.to_string(),
                reason: reason.to_string(),
                created_at: jiff::Timestamp::now().as_second(),
                expires_at: None,
            };
            match db.upsert_user_pin(&rec) {
                Ok(()) => ctx.toast(&format!("Saved {pref_kind} for {key}")),
                Err(err) => ctx.toast(&format!("Failed to save pin: {err}")),
            }
        }
        Err(err) => ctx.toast(&format!("Could not open state.db: {err}")),
    }
}

fn run_lane1_instant_updates(ctx: &Rc<AppContext>, items: &[UpdateItem]) {
    let total_dl: u64 = items.iter().map(|i| i.download_bytes).sum();
    let total_inst: i64 = items.iter().map(|i| i.install_bytes as i64).sum();
    let diff_items: Vec<TxDiffItem> = items
        .iter()
        .map(|i| TxDiffItem {
            section: TxDiffSection::Replacing,
            name: format!("{} ({})", i.pkg_name, i.arch),
            detail: format!(
                "{} -> {} · {} ({})",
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
                    "{} -> {} · {}{adv_note}",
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
