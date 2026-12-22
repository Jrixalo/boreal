// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Live Storage & System Health + System Doctor View (Jrixalo Design System v2.0.1):
//! - Real Fedora host profile (`HostProbe`) + honest `UnsafeSplitBoot` explanation
//! - `.jx-stat` summary cards (Reclaimable Space, Flatpak Runtimes, Orphan Folders, Host Health)
//! - `.jx-alert` callouts for locked RPM DB, missing GPG keys, PackageKit conflicts, low disk space
//! - Live orphaned `~/.var/app` residual directories (`FlatpakBackend::scan_orphaned_var_app`)
//!   with explicit `plain_alert_dialog` confirmation, off-main-thread deletion, and live row/stat updates
//! - Cross-scope duplicate Flatpak runtime waste (`calculate_cross_scope_runtime_cost`)
//! - GPG keyring health, `/system-update` symlink check, active DNF5 locks
//! - Strictly user-scoped, 1-click reversible Coexistence Handoff switches running off-main-thread
//!   with accurate initial state and clean revert on failure.

use crate::daemon_client::DaemonClient;
use crate::state::{AppContext, StateDbBackupStore, format_bytes};
use crate::views::fixit::{
    FixItCallbacks, FixItScenario, open_fixit_dialog, open_fixit_hub_dialog,
};
use crate::views::widgets::{
    apply_safe_ellipsize, build_pill, jx_alert, jx_section_overline, jx_stat_card,
    plain_action_row, plain_alert_dialog, plain_pref_group, plain_switch_row, row_icon,
    switch_row_icon,
};
use boreal_backends::{
    CoexistenceManager, CoexistenceStatus, CrossScopeRuntimeReport, Dnf5Backend, FlatpakBackend,
    GpgKeyringInfo, HostProbe, LockHolder, NeedsRestartingStatus, OrphanedAppData,
    SystemUpdateTarget,
};
use boreal_core::{HostProfile, InstallScope, SystemSnapshotSupport};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

const LOW_BOOT_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
const LOW_VAR_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB

struct DiskFreeProbe {
    mount_point: String,
    avail_bytes: u64,
}

struct DoctorSnapshot {
    host: HostProfile,
    orphans: Vec<OrphanedAppData>,
    dup_runtimes: CrossScopeRuntimeReport,
    gpg: GpgKeyringInfo,
    coexistence: CoexistenceStatus,
    locks: Vec<LockHolder>,
    needs_restarting: Option<NeedsRestartingStatus>,
    enabled_copr_repos: Vec<String>,
    low_disk_alerts: Vec<DiskFreeProbe>,
}

struct OrphanRowEntry {
    check: gtk4::CheckButton,
    row: adw::ActionRow,
    path: PathBuf,
    app_id: String,
    bytes: u64,
}

/// Build the Storage & System Health / System Doctor page.
pub fn build_storage_doctor_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    // Unboxed Horizontal Split Header (matching Installed & Updates)
    let hdr_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(16)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("SYSTEM HEALTH & STORAGE"));
    title_col.append(
        &gtk4::Label::builder()
            .label("Storage, Health & System Doctor")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Live Fedora diagnostics, orphaned Flatpak data cleaner, runtime deduplication, and desktop handoff.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    hdr_row.append(&title_col);

    let actions_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();

    let scan_status_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .margin_end(4)
        .visible(false)
        .build();
    let scan_spinner = gtk4::Spinner::builder()
        .spinning(false)
        .valign(gtk4::Align::Center)
        .build();
    scan_status_box.append(&scan_spinner);
    scan_status_box.append(
        &gtk4::Label::builder()
            .label("Scanning host…")
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    actions_row.append(&scan_status_box);

    let fixit_content = adw::ButtonContent::builder()
        .icon_name("boreal-fixit-symbolic")
        .label("Fix-It Assistant")
        .build();
    let fixit_btn = gtk4::Button::builder()
        .child(&fixit_content)
        .tooltip_text("Launch guided Fedora recovery workflows")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    {
        let ctx_f = Rc::clone(ctx);
        fixit_btn.connect_clicked(move |_| open_fixit_hub_dialog(&ctx_f));
    }
    actions_row.append(&fixit_btn);

    let rescan_content = adw::ButtonContent::builder()
        .icon_name("boreal-sync-symbolic")
        .label("Rescan")
        .build();
    let rescan_btn = gtk4::Button::builder()
        .child(&rescan_content)
        .tooltip_text("Re-probe host layout, orphaned data, GPG keyrings, and locks")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    actions_row.append(&rescan_btn);

    hdr_row.append(&actions_row);
    outer.append(&hdr_row);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .build();
    outer.append(&body);

    let scan_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let run_scan: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let body = body.clone();
        let rescan_btn = rescan_btn.clone();
        let scan_status_box = scan_status_box.clone();
        let scan_spinner = scan_spinner.clone();
        let scan_gen = Rc::clone(&scan_gen);

        Rc::new(move || {
            let my_gen = scan_gen.get().wrapping_add(1);
            scan_gen.set(my_gen);
            let full_done = Rc::new(Cell::new(false));

            scan_status_box.set_visible(true);
            scan_spinner.set_spinning(true);
            rescan_btn.set_sensitive(false);

            let cached_host = ctx.host_profile.borrow().clone();
            let ctx_fast = Rc::downgrade(&ctx);
            let body_fast = body.downgrade();
            let gen_fast = Rc::clone(&scan_gen);
            let full_flag_fast = Rc::clone(&full_done);

            // Stage A: Fast (< 40 ms) local filesystem & host probe without blocking on slow
            // `dnf5 needs-restarting` repo/python startup so the full Doctor view renders immediately.
            ctx.spawn_bg(
                async move {
                    let host = match cached_host {
                        Some(h) => h,
                        None => match DaemonClient::get_host_profile_if_running().await {
                            Some(profile) => profile,
                            None => HostProbe::detect().await,
                        },
                    };
                    tokio::task::spawn_blocking(move || {
                        let fp = FlatpakBackend::new();
                        let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
                        let dup_runtimes = fp.calculate_cross_scope_runtime_cost().unwrap_or(
                            CrossScopeRuntimeReport {
                                duplicates: Vec::new(),
                                total_wasted_bytes: 0,
                            },
                        );
                        let gpg = Dnf5Backend::scan_gpg_keyrings();
                        let coexistence = CoexistenceManager::new().inspect();
                        let locks = Dnf5Backend::new().check_locks();
                        let enabled_copr_repos = Dnf5Backend::scan_repo_files()
                            .into_iter()
                            .filter(|r| r.enabled && r.id.to_ascii_lowercase().contains("copr"))
                            .map(|r| r.id)
                            .collect();
                        DoctorSnapshot {
                            host,
                            orphans,
                            dup_runtimes,
                            gpg,
                            coexistence,
                            locks,
                            needs_restarting: None,
                            enabled_copr_repos,
                            low_disk_alerts: Vec::new(),
                        }
                    })
                    .await
                    .ok()
                },
                move |snap_opt| {
                    if gen_fast.get() != my_gen || full_flag_fast.get() {
                        return;
                    }
                    let (Some(ctx), Some(body), Some(snap)) =
                        (ctx_fast.upgrade(), body_fast.upgrade(), snap_opt)
                    else {
                        return;
                    };
                    *ctx.host_profile.borrow_mut() = Some(snap.host.clone());
                    render_doctor_snapshot(&ctx, &body, snap);
                },
            );

            let ctx_weak = Rc::downgrade(&ctx);
            let body_weak = body.downgrade();
            let btn_weak = rescan_btn.downgrade();
            let status_weak = scan_status_box.downgrade();
            let spin_weak = scan_spinner.downgrade();
            let gen_done = Rc::clone(&scan_gen);
            let full_flag_done = Rc::clone(&full_done);

            ctx.spawn_bg(
                async move {
                    let host = match DaemonClient::get_host_profile_if_running().await {
                        Some(profile) => profile,
                        None => HostProbe::detect().await,
                    };
                    let fp = FlatpakBackend::new();
                    let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
                    let dup_runtimes = fp.calculate_cross_scope_runtime_cost().unwrap_or(
                        CrossScopeRuntimeReport {
                            duplicates: Vec::new(),
                            total_wasted_bytes: 0,
                        },
                    );
                    let gpg = Dnf5Backend::scan_gpg_keyrings();
                    let coexistence = match DaemonClient::get_coexistence_status_if_running().await
                    {
                        Some(status) => status,
                        None => CoexistenceManager::new().inspect(),
                    };
                    let dnf = Dnf5Backend::new();
                    let locks = dnf.check_locks();
                    let needs_restarting = dnf.needs_restarting().await.ok();
                    let enabled_copr_repos = Dnf5Backend::scan_repo_files()
                        .into_iter()
                        .filter(|r| r.enabled && r.id.to_ascii_lowercase().contains("copr"))
                        .map(|r| r.id)
                        .collect();

                    let mut low_disk_alerts = Vec::new();
                    if let Some(avail) = probe_free_bytes("/boot").await
                        && avail < LOW_BOOT_BYTES
                    {
                        low_disk_alerts.push(DiskFreeProbe {
                            mount_point: "/boot".to_string(),
                            avail_bytes: avail,
                        });
                    }
                    if let Some(avail) = probe_free_bytes("/var").await
                        && avail < LOW_VAR_BYTES
                    {
                        low_disk_alerts.push(DiskFreeProbe {
                            mount_point: "/var".to_string(),
                            avail_bytes: avail,
                        });
                    }

                    DoctorSnapshot {
                        host,
                        orphans,
                        dup_runtimes,
                        gpg,
                        coexistence,
                        locks,
                        needs_restarting,
                        enabled_copr_repos,
                        low_disk_alerts,
                    }
                },
                move |snap| {
                    if gen_done.get() != my_gen {
                        return;
                    }
                    full_flag_done.set(true);
                    if let Some(sp) = spin_weak.upgrade() {
                        sp.set_spinning(false);
                    }
                    if let Some(sb) = status_weak.upgrade() {
                        sb.set_visible(false);
                    }
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(body)) = (ctx_weak.upgrade(), body_weak.upgrade()) else {
                        return;
                    };
                    *ctx.host_profile.borrow_mut() = Some(snap.host.clone());
                    render_doctor_snapshot(&ctx, &body, snap);
                },
            );
        })
    };

    {
        let scan = Rc::clone(&run_scan);
        rescan_btn.connect_clicked(move |_| scan());
    }
    run_scan();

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

async fn probe_free_bytes(mount: &str) -> Option<u64> {
    if !std::path::Path::new(mount).exists() {
        return None;
    }
    let out = tokio::process::Command::new("df")
        .args(["-B1", "--output=avail", mount])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)?
        .trim()
        .parse::<u64>()
        .ok()
}

/// Helper to build a live-updatable `.jx-stat` card returning `(card, value_label, note_label)`.
fn build_live_stat_card(
    label: &str,
    value: &str,
    note: &str,
) -> (gtk4::Box, gtk4::Label, gtk4::Label) {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .width_request(132)
        .css_classes(["jx-stat"])
        .build();
    let overline = jx_section_overline(label);
    apply_safe_ellipsize(&overline, 20);
    card.append(&overline);

    let val_lbl = gtk4::Label::builder()
        .label(value)
        .xalign(0.0)
        .css_classes(["jx-stat-value"])
        .build();
    apply_safe_ellipsize(&val_lbl, 14);
    card.append(&val_lbl);

    let note_lbl = gtk4::Label::builder()
        .label(note)
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    apply_safe_ellipsize(&note_lbl, 22);
    card.append(&note_lbl);

    (card, val_lbl, note_lbl)
}

fn render_doctor_snapshot(ctx: &Rc<AppContext>, body: &gtk4::Box, snap: DoctorSnapshot) {
    while let Some(ch) = body.first_child() {
        body.remove(&ch);
    }

    let initial_orphan_bytes: u64 = snap.orphans.iter().map(|o| o.bytes).sum();
    let dup_wasted_bytes = snap.dup_runtimes.total_wasted_bytes;
    let total_reclaimable = initial_orphan_bytes.saturating_add(dup_wasted_bytes);

    let mut issue_count = 0usize;
    if !snap.locks.is_empty() {
        issue_count += 1;
    }
    if snap.gpg.fedora_keys.is_empty() {
        issue_count += 1;
    }
    if snap.coexistence.packagekit_collision_risk {
        issue_count += 1;
    }
    issue_count += snap.low_disk_alerts.len();

    // 0. Summary Stat Cards (`.jx-stat` with tabular-nums)
    let stats_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(10)
        .row_spacing(10)
        .build();

    let (reclaim_card, reclaim_val_lbl, reclaim_note_lbl) = build_live_stat_card(
        "RECLAIMABLE SPACE",
        &format_bytes(total_reclaimable),
        &format!(
            "{} orphans + {} dup runtimes",
            format_bytes(initial_orphan_bytes),
            format_bytes(dup_wasted_bytes)
        ),
    );
    stats_flow.insert(&reclaim_card, -1);

    stats_flow.insert(
        &jx_stat_card(
            "FLATPAK RUNTIMES",
            &format!("{} dup", snap.dup_runtimes.duplicates.len()),
            Some(&format!(
                "{} cross-scope waste",
                format_bytes(dup_wasted_bytes)
            )),
        ),
        -1,
    );

    let (orphan_card, orphan_val_lbl, orphan_note_lbl) = build_live_stat_card(
        "ORPHAN FOLDERS",
        &snap.orphans.len().to_string(),
        &format!("{} in ~/.var/app", format_bytes(initial_orphan_bytes)),
    );
    stats_flow.insert(&orphan_card, -1);

    let health_value = if issue_count == 0 {
        "Healthy".to_string()
    } else {
        format!("{issue_count} Alert(s)")
    };
    let health_note = if snap
        .needs_restarting
        .as_ref()
        .is_some_and(|n| n.reboot_required)
    {
        "Reboot recommended"
    } else if issue_count == 0 {
        "All checks passing"
    } else {
        "See callouts below"
    };
    stats_flow.insert(
        &jx_stat_card("HOST HEALTH", &health_value, Some(health_note)),
        -1,
    );
    body.append(&stats_flow);

    // 0b. Inline `.jx-alert` Callouts for Any Detected Issues
    let alerts_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    let mut has_alerts = false;

    if !snap.locks.is_empty() {
        has_alerts = true;
        let detail = snap
            .locks
            .iter()
            .map(|l| {
                let cmd = if l.cmdline.is_empty() {
                    "unknown"
                } else {
                    l.cmdline.as_str()
                };
                format!("{} held by PID {} ({cmd})", l.path.display(), l.pid)
            })
            .collect::<Vec<_>>()
            .join("; ");
        alerts_box.append(&jx_alert(
            "warning",
            "boreal-pin-symbolic",
            "Active RPM / DNF5 Transaction Lock Detected",
            Some(&detail),
        ));
    }

    if snap.gpg.fedora_keys.is_empty() {
        has_alerts = true;
        alerts_box.append(&jx_alert(
            "danger",
            "boreal-key-symbolic",
            "Missing Fedora RPM GPG Keys",
            Some(&format!(
                "No official Fedora GPG keys found in {}. RPM signature verification will fail until fedora-gpg-keys is restored.",
                snap.gpg.primary_dir.display()
            )),
        ));
    }

    if snap.coexistence.packagekit_collision_risk {
        has_alerts = true;
        alerts_box.append(&jx_alert(
            "danger",
            "boreal-warning-symbolic",
            "PackageKit /system-update Conflict Detected",
            Some("Another store armed /system-update. Reboot or clear the PackageKit prepared update before staging a dnf5 offline update."),
        ));
    }

    for disk in &snap.low_disk_alerts {
        has_alerts = true;
        alerts_box.append(&jx_alert(
            "warning",
            "boreal-storage-symbolic",
            &format!("Low Disk Space on {}", disk.mount_point),
            Some(&format!(
                "Only {} available on {}. Use the Fix-It Low Disk Space workflow or clean orphaned data below.",
                format_bytes(disk.avail_bytes),
                disk.mount_point
            )),
        ));
    }

    if let Some(ref nr) = snap.needs_restarting
        && nr.reboot_required
    {
        has_alerts = true;
        alerts_box.append(&jx_alert(
            "info",
            "boreal-reboot-symbolic",
            "System Reboot Recommended",
            Some(&format!(
                "{} updated package(s)/service(s) require a reboot to finish applying.",
                nr.packages.len() + nr.services.len()
            )),
        ));
    }

    if has_alerts {
        body.append(&alerts_box);
    }

    // 1. Live Fedora Host Profile & OS Snapshot Safety
    let host_group = plain_pref_group("Live Fedora Host Profile", None);

    let os_row = plain_action_row(
        &format!(
            "{} {} ({})",
            snap.host.os_name, snap.host.version_id, snap.host.arch
        ),
        Some(&format!(
            "Mode: {:?} · Desktop: {} ({}) · Variant: {}",
            snap.host.mode,
            snap.host.desktop,
            if snap.host.is_wayland {
                "Wayland"
            } else {
                "X11"
            },
            if snap.host.variant_id.is_empty() {
                "standard"
            } else {
                &snap.host.variant_id
            }
        )),
    );
    os_row.add_suffix(&build_pill(
        if snap.host.is_wayland {
            "Wayland"
        } else {
            "X11"
        },
        if snap.host.is_wayland {
            "pill-safe"
        } else {
            "pill-warn"
        },
        None,
    ));
    row_icon(&os_row, "boreal-wayland-symbolic");
    host_group.add(&os_row);

    let backends_row = plain_action_row(
        "Detected Package & Runtime Backends",
        Some(&format!(
            "dnf5daemon: {} · Flatpak: {} · fwupd: {} · bootc: {} · Homebrew: {} · Distrobox: {} · mise: {}",
            yn(snap.host.has_dnf5daemon),
            yn(snap.host.has_flatpak),
            yn(snap.host.has_fwupd),
            yn(snap.host.has_bootc),
            yn(snap.host.has_homebrew),
            yn(snap.host.has_distrobox),
            yn(snap.host.has_mise),
        )),
    );
    row_icon(&backends_row, "boreal-repo-symbolic");
    host_group.add(&backends_row);

    // Honest Btrfs / Split-`/boot` Explanation
    let (snap_title, snap_sub, snap_badge, snap_css, snap_tooltip): (
        String,
        String,
        &'static str,
        &'static str,
        Option<&'static str>,
    ) = match &snap.host.snapshot_support {
        SystemSnapshotSupport::UnsafeSplitBoot {
            root_fstype,
            boot_fstype,
            reason,
        } => (
            format!("OS Rollback Guardrail · Split /boot ({root_fstype} / + {boot_fstype} /boot)"),
            format!(
                "{reason} OS rollback is disabled to protect /boot sync; ~/.var/app snapshots still use fast Btrfs CoW reflinks."
            ),
            "Protected",
            "pill-warn",
            Some("OS rollback disabled on split /boot; ~/.var/app snapshots active"),
        ),
        SystemSnapshotSupport::NativeAtomicDeployments => (
            "Native Atomic OSTree / bootc Deployments".to_string(),
            "Atomic image rollbacks and deployment pinning are natively supported.".to_string(),
            "Atomic Native",
            "pill-safe",
            None,
        ),
        SystemSnapshotSupport::VerifiedUnifiedBtrfs {
            snapper_config,
            has_grub_btrfs,
        } => (
            format!("Verified Unified Btrfs (snapper: {snapper_config})"),
            format!("grub-btrfs boot sync present: {has_grub_btrfs}"),
            "Unified Btrfs",
            "pill-safe",
            None,
        ),
        SystemSnapshotSupport::UnsupportedFilesystem { root_fstype } => (
            format!("OS Rollback Unsupported ({root_fstype})"),
            "Standard filesystem layout without unified root+/boot snapshots; use DNF5 history undo and Flatpak app snapshots.".to_string(),
            "Standard FS",
            "pill-muted",
            None,
        ),
    };
    let snap_row = plain_action_row(&snap_title, Some(&snap_sub));
    row_icon(&snap_row, "boreal-snapshot-symbolic");
    snap_row.add_suffix(&build_pill(snap_badge, snap_css, snap_tooltip));
    host_group.add(&snap_row);

    let gpu_row = plain_action_row(
        "Hybrid GPU Wake-Prevention Policy",
        Some(&format!("{:?}", ctx.gpu_decision)),
    );
    row_icon(&gpu_row, "boreal-gpu-symbolic");
    host_group.add(&gpu_row);
    body.append(&host_group);

    // 2. Live Orphaned `~/.var/app` Residual Directories + Confirmed Off-Thread `[Clean Selected]`
    let orphan_group = plain_pref_group(
        "Orphaned Flatpak Data (~/.var/app)",
        Some(
            "Residual user data directories belonging to Flatpak applications that are no longer installed.",
        ),
    );

    let orphan_entries: Rc<RefCell<Vec<OrphanRowEntry>>> = Rc::new(RefCell::new(Vec::new()));

    let orphan_hdr_row = plain_action_row(
        &format!(
            "{} orphaned folder(s) found ({})",
            snap.orphans.len(),
            format_bytes(initial_orphan_bytes)
        ),
        Some("Select residual folders below to reclaim disk space safely."),
    );
    let clean_btn = gtk4::Button::builder()
        .label("Clean Selected")
        .tooltip_text("Confirm and permanently delete selected orphaned ~/.var/app directories")
        .valign(gtk4::Align::Center)
        .css_classes(["destructive-action"])
        .sensitive(!snap.orphans.is_empty())
        .build();
    row_icon(&orphan_hdr_row, "boreal-storage-symbolic");
    orphan_hdr_row.add_suffix(&clean_btn);
    orphan_group.add(&orphan_hdr_row);

    for orphan in &snap.orphans {
        let cb = gtk4::CheckButton::builder()
            .active(true)
            .valign(gtk4::Align::Center)
            .build();
        cb.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Select orphaned data for {}",
            orphan.app_id
        ))]);
        let row = plain_action_row(
            &orphan.app_id,
            Some(&format!(
                "{} · {} files · {}",
                format_bytes(orphan.bytes),
                orphan.file_count,
                orphan.path.display()
            )),
        );
        row.add_prefix(&cb);
        row_icon(&row, "boreal-folder-symbolic");
        let size_pill = build_pill(&format_bytes(orphan.bytes), "pill-warn", None);
        size_pill.add_css_class("jx-mono");
        row.add_suffix(&size_pill);
        orphan_group.add(&row);
        orphan_entries.borrow_mut().push(OrphanRowEntry {
            check: cb,
            row,
            path: orphan.path.clone(),
            app_id: orphan.app_id.clone(),
            bytes: orphan.bytes,
        });
    }

    {
        let ctx_c = Rc::clone(ctx);
        let entries_rc = Rc::clone(&orphan_entries);
        let group_c = orphan_group.clone();
        let hdr_c = orphan_hdr_row.clone();
        let reclaim_val_c = reclaim_val_lbl.clone();
        let reclaim_note_c = reclaim_note_lbl.clone();
        let orphan_val_c = orphan_val_lbl.clone();
        let orphan_note_c = orphan_note_lbl.clone();
        let var_app_root = FlatpakBackend::new().paths().var_app_dir.clone();

        clean_btn.connect_clicked(move |btn| {
            let selected: Vec<(PathBuf, String, u64)> = entries_rc
                .borrow()
                .iter()
                .filter(|e| e.check.is_active())
                .map(|e| (e.path.clone(), e.app_id.clone(), e.bytes))
                .collect();
            if selected.is_empty() {
                ctx_c.toast("No orphaned directories selected.");
                return;
            }

            let sel_bytes: u64 = selected.iter().map(|(_, _, b)| *b).sum();
            let mut list_lines: Vec<String> = selected
                .iter()
                .take(12)
                .map(|(_, id, b)| format!("• {id} ({})", format_bytes(*b)))
                .collect();
            if selected.len() > 12 {
                list_lines.push(format!("• … and {} more folder(s)", selected.len() - 12));
            }
            let body_msg = format!(
                "Permanently delete {} selected orphaned ~/.var/app folder(s) totaling {}?\n\n{}\n\nThis action cannot be undone.",
                selected.len(),
                format_bytes(sel_bytes),
                list_lines.join("\n")
            );

            let confirm = plain_alert_dialog("Delete Orphaned Flatpak Data?", &body_msg);
            confirm.add_responses(&[
                ("cancel", "Cancel"),
                ("delete", "Delete Permanently"),
            ]);
            confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            confirm.set_default_response(Some("cancel"));
            confirm.set_close_response("cancel");

            let ctx_del = Rc::clone(&ctx_c);
            let entries_del = Rc::clone(&entries_rc);
            let group_del = group_c.clone();
            let hdr_del = hdr_c.clone();
            let btn_del = btn.clone();
            let root_del = var_app_root.clone();
            let r_val = reclaim_val_c.clone();
            let r_note = reclaim_note_c.clone();
            let o_val = orphan_val_c.clone();
            let o_note = orphan_note_c.clone();

            confirm.connect_response(None, move |_, resp| {
                if resp != "delete" {
                    return;
                }
                btn_del.set_sensitive(false);
                let paths_bg: Vec<(PathBuf, u64)> =
                    selected.iter().map(|(p, _, b)| (p.clone(), *b)).collect();
                let root_bg = root_del.clone();

                let ctx_weak = Rc::downgrade(&ctx_del);
                let entries_cb = Rc::clone(&entries_del);
                let group_weak = group_del.downgrade();
                let hdr_weak = hdr_del.downgrade();
                let btn_weak = btn_del.downgrade();
                let r_val_w = r_val.downgrade();
                let r_note_w = r_note.downgrade();
                let o_val_w = o_val.downgrade();
                let o_note_w = o_note.downgrade();

                // Run filesystem deletion strictly OFF the GTK main thread
                ctx_del.spawn_bg(
                    async move {
                        let mut removed_paths = Vec::new();
                        let mut reclaimed_bytes = 0u64;
                        let mut failed_count = 0usize;
                        for (p, bytes) in paths_bg {
                            if p.parent() == Some(root_bg.as_path()) {
                                match std::fs::remove_dir_all(&p) {
                                    Ok(()) => {
                                        removed_paths.push(p);
                                        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                                    }
                                    Err(_) => failed_count += 1,
                                }
                            } else {
                                failed_count += 1;
                            }
                        }
                        (removed_paths, reclaimed_bytes, failed_count)
                    },
                    move |(removed_paths, reclaimed_bytes, failed_count)| {
                        // Remove deleted rows immediately from UI & recalculate totals
                        let mut list = entries_cb.borrow_mut();
                        if let Some(group) = group_weak.upgrade() {
                            for entry in list.iter() {
                                if removed_paths.contains(&entry.path) {
                                    group.remove(&entry.row);
                                }
                            }
                        }
                        list.retain(|e| !removed_paths.contains(&e.path));

                        let rem_count = list.len();
                        let rem_bytes: u64 = list.iter().map(|e| e.bytes).sum();
                        let new_total_reclaimable =
                            rem_bytes.saturating_add(dup_wasted_bytes);

                        if let Some(hdr) = hdr_weak.upgrade() {
                            hdr.set_title(&format!(
                                "{rem_count} orphaned folder(s) found ({})",
                                format_bytes(rem_bytes)
                            ));
                        }
                        if let Some(b) = btn_weak.upgrade() {
                            b.set_sensitive(rem_count > 0);
                        }
                        if let Some(v) = r_val_w.upgrade() {
                            v.set_label(&format_bytes(new_total_reclaimable));
                        }
                        if let Some(n) = r_note_w.upgrade() {
                            n.set_label(&format!(
                                "{} orphans + {} dup runtimes",
                                format_bytes(rem_bytes),
                                format_bytes(dup_wasted_bytes)
                            ));
                        }
                        if let Some(v) = o_val_w.upgrade() {
                            v.set_label(&rem_count.to_string());
                        }
                        if let Some(n) = o_note_w.upgrade() {
                            n.set_label(&format!(
                                "{} in ~/.var/app",
                                format_bytes(rem_bytes)
                            ));
                        }

                        if let Some(ctx) = ctx_weak.upgrade() {
                            if failed_count == 0 {
                                ctx.toast(&format!(
                                    "Cleaned {} orphaned ~/.var/app folder(s) ({} reclaimed)",
                                    removed_paths.len(),
                                    format_bytes(reclaimed_bytes)
                                ));
                            } else {
                                ctx.toast(&format!(
                                    "Cleaned {} folder(s) ({}); {} failed to delete",
                                    removed_paths.len(),
                                    format_bytes(reclaimed_bytes),
                                    failed_count
                                ));
                            }
                        }
                    },
                );
            });

            let parent = ctx_c.window_widget();
            confirm.present(parent.as_ref());
        });
    }
    body.append(&orphan_group);

    // 3. Cross-Scope Duplicate Flatpak Runtime Waste
    let rt_group = plain_pref_group(
        "Cross-Scope Duplicate Flatpak Runtimes",
        Some(
            "Runtimes installed in BOTH system (/var/lib/flatpak) and user (~/.local/share/flatpak) scopes.",
        ),
    );

    let rt_hdr = plain_action_row(
        &format!(
            "{} duplicated runtime(s) · {} reclaimable",
            snap.dup_runtimes.duplicates.len(),
            format_bytes(snap.dup_runtimes.total_wasted_bytes)
        ),
        Some("Run unused runtime cleanup across both user and system Flatpak installations."),
    );
    let prune_btn = gtk4::Button::builder()
        .label("Clean Unused Runtimes")
        .tooltip_text("Run flatpak uninstall --unused for both --user and --system scopes")
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_p = Rc::clone(ctx);
        prune_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let job = ctx_p.start_activity("Clean unused Flatpak runtimes", "flatpak");
            let cw = Rc::downgrade(&ctx_p);
            let btn_weak = btn.downgrade();
            let sudo = ctx_p.sudo();
            ctx_p.spawn_bg(
                async move {
                    let fp = FlatpakBackend::new();
                    let user_res = fp
                        .uninstall_unused(InstallScope::User)
                        .await
                        .map_err(|e| e.to_string());
                    let sys_res = sudo
                        .run_flatpak_capture(
                            InstallScope::System,
                            &[
                                "uninstall",
                                "--system",
                                "--unused",
                                "-y",
                                "--noninteractive",
                            ],
                        )
                        .await
                        .map_err(|e| e.to_string());
                    (user_res, sys_res)
                },
                move |(user_res, sys_res)| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let Some(ctx) = cw.upgrade() else {
                        return;
                    };
                    match (user_res, sys_res) {
                        (Ok(_), Ok(_)) => {
                            ctx.finish_activity(
                                job,
                                true,
                                "Unused runtimes pruned (user & system)",
                            );
                            ctx.toast(
                                "Unused Flatpak runtimes cleaned across user and system scopes",
                            );
                        }
                        (Err(eu), Ok(_)) => {
                            let msg = format!("--user cleanup failed ({eu}); --system succeeded");
                            ctx.finish_activity(job, false, &msg);
                            ctx.toast(&msg);
                        }
                        (Ok(_), Err(es)) => {
                            let msg = format!("--system cleanup failed ({es}); --user succeeded");
                            ctx.finish_activity(job, false, &msg);
                            ctx.toast(&msg);
                        }
                        (Err(eu), Err(es)) => {
                            let msg = format!("Cleanup failed — --user: {eu}; --system: {es}");
                            ctx.finish_activity(job, false, &msg);
                            ctx.toast(&msg);
                        }
                    }
                },
            );
        });
    }
    row_icon(&rt_hdr, "boreal-package-symbolic");
    rt_hdr.add_suffix(&prune_btn);
    rt_group.add(&rt_hdr);

    for dup in &snap.dup_runtimes.duplicates {
        let r = plain_action_row(
            &format!("{}//{}", dup.runtime_id, dup.branch),
            Some(&format!(
                "System: {} · User: {}",
                format_bytes(dup.system_bytes),
                format_bytes(dup.user_bytes)
            )),
        );
        let pill = build_pill(
            &format!("Wasted: {}", format_bytes(dup.wasted_bytes)),
            "pill-warn",
            None,
        );
        pill.add_css_class("jx-mono");
        row_icon(&r, "boreal-package-symbolic");
        r.add_suffix(&pill);
        rt_group.add(&r);
    }
    body.append(&rt_group);

    // 4. System Doctor Diagnostics (GPG Keyring, `/system-update`, DNF5 Locks, Needs-Restarting)
    let doc_group = plain_pref_group("System Doctor Diagnostics", None);

    let gpg_row = plain_action_row(
        "Fedora RPM GPG Keyring Health",
        Some(&format!(
            "{} keys in {} · {} local keys in {}",
            snap.gpg.fedora_keys.len(),
            snap.gpg.primary_dir.display(),
            snap.gpg.local_keys.len(),
            snap.gpg.fallback_dir.display()
        )),
    );
    gpg_row.add_suffix(&build_pill(
        if !snap.gpg.fedora_keys.is_empty() {
            "Healthy"
        } else {
            "Keys Missing"
        },
        if !snap.gpg.fedora_keys.is_empty() {
            "pill-safe"
        } else {
            "pill-danger"
        },
        None,
    ));
    row_icon(&gpg_row, "boreal-key-symbolic");
    doc_group.add(&gpg_row);

    let (su_sub, su_pill, su_css) = match &snap.coexistence.system_update_symlink {
        SystemUpdateTarget::None => (
            "No /system-update symlink armed (clean)".to_string(),
            "Clean",
            "pill-safe",
        ),
        SystemUpdateTarget::Dnf5Offline { target } => (
            format!("Armed for dnf5 offline update -> {}", target.display()),
            "dnf5 Offline",
            "pill-accent",
        ),
        SystemUpdateTarget::PackageKitPrepared { target } => (
            format!(
                "COLLISION RISK: PackageKit prepared-update active -> {} (reboot or clear before dnf5 offline)",
                target.display()
            ),
            "PackageKit Conflict",
            "pill-danger",
        ),
        SystemUpdateTarget::Other { target } => (
            format!("Points to {}", target.display()),
            "Custom",
            "pill-warn",
        ),
    };
    let su_row = plain_action_row("/system-update Symlink Check", Some(&su_sub));
    su_row.add_suffix(&build_pill(su_pill, su_css, None));
    row_icon(&su_row, "boreal-warning-symbolic");
    doc_group.add(&su_row);

    let lock_sub = if snap.locks.is_empty() {
        "Zero active RPM / DNF5 transaction locks.".to_string()
    } else {
        snap.locks
            .iter()
            .map(|l| {
                let cmd = if l.cmdline.is_empty() {
                    "unknown"
                } else {
                    l.cmdline.as_str()
                };
                format!("{} held by PID {} ({cmd})", l.path.display(), l.pid)
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let lock_row = plain_action_row(
        "DNF5 / RPM Transaction Locks (fcntl F_GETLK)",
        Some(&lock_sub),
    );
    lock_row.add_suffix(&build_pill(
        if snap.locks.is_empty() {
            "Unlocked"
        } else {
            "Locked"
        },
        if snap.locks.is_empty() {
            "pill-safe"
        } else {
            "pill-warn"
        },
        None,
    ));
    row_icon(&lock_row, "boreal-sandbox-symbolic");
    doc_group.add(&lock_row);

    if let Some(ref nr) = snap.needs_restarting {
        let nr_row = plain_action_row(
            "Pending Reboot Check (dnf5 needs-restarting)",
            Some(&if nr.reboot_required {
                format!(
                    "Reboot recommended ({} triggering packages/services)",
                    nr.packages.len() + nr.services.len()
                )
            } else {
                "Running kernel and core libraries match installed packages.".to_string()
            }),
        );
        nr_row.add_suffix(&build_pill(
            if nr.reboot_required {
                "Reboot Needed"
            } else {
                "Clean"
            },
            if nr.reboot_required {
                "pill-warn"
            } else {
                "pill-safe"
            },
            None,
        ));
        row_icon(&nr_row, "boreal-reboot-symbolic");
        doc_group.add(&nr_row);
    }
    body.append(&doc_group);

    // 5. Reversible Desktop Coexistence Handoff (GNOME Software 51 & KDE Discover 6.8)
    // Strictly off-main-thread execution + re-entrancy guard + clean revert on any error!
    let coex_group = plain_pref_group(
        "Desktop Store Coexistence Handoff (100% Reversible)",
        Some(
            "Strictly user-scoped (~/.config) — zero /etc mutation. Original values are backed up in state.db::coexistence_backup.",
        ),
    );

    let guard = Rc::new(Cell::new(false));

    let gnome_initial_active = snap.coexistence.gnome_software_user_masked
        || snap.coexistence.gnome_search_provider_disabled;
    let sw_gnome = plain_switch_row(
        "GNOME Software 51 User Handoff",
        Some(&format!(
            "User-masks gnome-software.service & disables duplicate GNOME Overview search hits (unit installed: {}, masked: {}, search disabled: {})",
            yn(snap.coexistence.gnome_software_unit_installed),
            yn(snap.coexistence.gnome_software_user_masked),
            yn(snap.coexistence.gnome_search_provider_disabled),
        )),
        gnome_initial_active,
    );
    {
        let ctx_g = Rc::clone(ctx);
        let guard_g = Rc::clone(&guard);
        sw_gnome.connect_active_notify(move |sw| {
            if guard_g.get() {
                return;
            }
            let desired = sw.is_active();
            sw.set_sensitive(false);
            let paths = ctx_g.paths.clone();
            let ctx_weak = Rc::downgrade(&ctx_g);
            let sw_weak = sw.downgrade();
            let guard_done = Rc::clone(&guard_g);

            ctx_g.spawn_bg(
                async move {
                    let mgr = CoexistenceManager::new();
                    let mut store = StateDbBackupStore::open(&paths)
                        .map_err(|e| format!("state.db error: {e}"))?;
                    if desired {
                        mgr.handoff_gnome(&mut store)
                    } else {
                        mgr.restore_gnome(&mut store)
                    }
                    .map_err(|e| format!("GNOME coexistence toggle failed: {e}"))
                },
                move |res| {
                    if let Some(sw_w) = sw_weak.upgrade() {
                        sw_w.set_sensitive(true);
                        if res.is_err() {
                            guard_done.set(true);
                            sw_w.set_active(!desired);
                            guard_done.set(false);
                        }
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        match res {
                            Ok(()) => ctx.toast(if desired {
                                "GNOME Software handed off cleanly (reversible)"
                            } else {
                                "GNOME Software restored to original state"
                            }),
                            Err(err) => ctx.toast(&err),
                        }
                    }
                },
            );
        });
    }
    switch_row_icon(&sw_gnome, "boreal-explore-symbolic");
    coex_group.add(&sw_gnome);

    let kde_initial_active = snap.coexistence.kde_discover_notifier_hidden
        || snap.coexistence.kde_krunner_appstream_disabled;
    let sw_kde = plain_switch_row(
        "KDE Discover 6.8 & KRunner Handoff",
        Some(&format!(
            "Hides user Discover update notifier & disables duplicate krunner_appstream hits (notifier installed: {}, hidden: {}, krunner disabled: {})",
            yn(snap.coexistence.kde_discover_notifier_installed),
            yn(snap.coexistence.kde_discover_notifier_hidden),
            yn(snap.coexistence.kde_krunner_appstream_disabled),
        )),
        kde_initial_active,
    );
    {
        let ctx_k = Rc::clone(ctx);
        let guard_k = Rc::clone(&guard);
        sw_kde.connect_active_notify(move |sw| {
            if guard_k.get() {
                return;
            }
            let desired = sw.is_active();
            sw.set_sensitive(false);
            let paths = ctx_k.paths.clone();
            let ctx_weak = Rc::downgrade(&ctx_k);
            let sw_weak = sw.downgrade();
            let guard_done = Rc::clone(&guard_k);

            ctx_k.spawn_bg(
                async move {
                    let mgr = CoexistenceManager::new();
                    let mut store = StateDbBackupStore::open(&paths)
                        .map_err(|e| format!("state.db error: {e}"))?;
                    if desired {
                        mgr.handoff_kde(&mut store)
                    } else {
                        mgr.restore_kde(&mut store)
                    }
                    .map_err(|e| format!("KDE coexistence toggle failed: {e}"))
                },
                move |res| {
                    if let Some(sw_w) = sw_weak.upgrade() {
                        sw_w.set_sensitive(true);
                        if res.is_err() {
                            guard_done.set(true);
                            sw_w.set_active(!desired);
                            guard_done.set(false);
                        }
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        match res {
                            Ok(()) => ctx.toast(if desired {
                                "KDE Discover notifier & KRunner handed off (reversible)"
                            } else {
                                "KDE Discover & KRunner restored cleanly"
                            }),
                            Err(err) => ctx.toast(&err),
                        }
                    }
                },
            );
        });
    }
    switch_row_icon(&sw_kde, "boreal-explore-symbolic");
    coex_group.add(&sw_kde);
    body.append(&coex_group);

    // 6. Actionable "Fix-It" Recovery Workflows (All 6 Reconciled Fedora Workflows)
    let fixit_group = plain_pref_group(
        "Actionable Fix-It Recovery Workflows (Fedora-Legal)",
        Some(
            "Guided 1-click recovery dialogs for conflicts, disk space, GPG keys, media codecs, blurry Electron Wayland apps, and 404 COPR repos.",
        ),
    );

    let quick_rows: Vec<(&str, &str, FixItScenario)> = vec![
        (
            "DNF5 Package Conflict Solver",
            "Run a generic secondary dry-run swap preview without breaking protected packages.",
            FixItScenario::DnfConflict {
                targets: Vec::new(),
                summary: "Preview a safe DNF5 package swap via dry-run solving.".to_string(),
                problems: Vec::new(),
            },
        ),
        (
            "Low /boot or /var Disk Space Cleaner",
            "Inspect free space, unused runtimes, orphaned ~/.var/app residuals, and old kernels.",
            FixItScenario::LowDiskSpace {
                mount_point: "/boot".to_string(),
                detail: "Reclaim space safely and inspect installed kernels on /boot.".to_string(),
            },
        ),
        (
            "Fedora Media Codecs & Third-Party Repos",
            "Enable official Cisco OpenH264 and configure fedora-third-party repositories.",
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
        ),
        (
            "Blurry Electron App on Scaled Wayland",
            "Apply safe ELECTRON_OZONE_PLATFORM_HINT=auto + Wayland/fallback-x11 override (or hardened !x11).",
            FixItScenario::BlurryElectronWayland {
                app_id: String::new(),
                display_name: String::new(),
            },
        ),
        (
            "Broken / 404 COPR Repo After Upgrade",
            "Temporarily disable stale enabled COPR repositories blocking system updates.",
            FixItScenario::BrokenCoprRepo {
                repo_ids: snap.enabled_copr_repos,
                error_detail:
                    "Disable broken/404 COPR repositories so Fedora updates continue cleanly."
                        .to_string(),
            },
        ),
    ];

    for (title, sub, scenario) in quick_rows {
        let row = plain_action_row(title, Some(sub));
        row_icon(&row, "boreal-fixit-symbolic");
        row.set_activatable(true);
        row.add_suffix(&gtk4::Image::from_icon_name(
            "boreal-chevron-right-symbolic",
        ));
        let ctx_f = Rc::clone(ctx);
        row.connect_activated(move |_| {
            open_fixit_dialog(&ctx_f, scenario.clone(), FixItCallbacks::default());
        });
        fixit_group.add(&row);
    }

    let hub_row = plain_action_row(
        "Open All 6 Fix-It Recovery Workflows…",
        Some("Includes Untrusted Repository GPG Key Inspector and guided recovery hub."),
    );
    hub_row.set_activatable(true);
    row_icon(&hub_row, "boreal-fixit-symbolic");
    hub_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_h = Rc::clone(ctx);
        hub_row.connect_activated(move |_| open_fixit_hub_dialog(&ctx_h));
    }
    fixit_group.add(&hub_row);
    body.append(&fixit_group);
}

fn yn(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}
