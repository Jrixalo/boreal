//! Live Storage & System Health + System Doctor View:
//! - Real Fedora host profile (`HostProbe`) + honest `UnsafeSplitBoot` explanation
//! - Live orphaned `~/.var/app` residual directories (`FlatpakBackend::scan_orphaned_var_app`) + `[Clean Selected]`
//! - Cross-scope duplicate Flatpak runtime waste (`calculate_cross_scope_runtime_cost`)
//! - GPG keyring health (`Dnf5Backend::scan_gpg_keyrings`), `/system-update` symlink check, active DNF5 locks
//! - Strictly user-scoped, 1-click reversible Coexistence Handoff switches for GNOME Software 51 & KDE Discover 6.8.

use crate::daemon_client::DaemonClient;
use crate::state::{AppContext, StateDbBackupStore, format_bytes};
use crate::views::fixit::{
    FixItCallbacks, FixItScenario, open_fixit_dialog, open_fixit_hub_dialog,
};
use crate::views::widgets::build_pill;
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

struct DoctorSnapshot {
    host: HostProfile,
    orphans: Vec<OrphanedAppData>,
    dup_runtimes: CrossScopeRuntimeReport,
    gpg: GpgKeyringInfo,
    coexistence: CoexistenceStatus,
    locks: Vec<LockHolder>,
    needs_restarting: Option<NeedsRestartingStatus>,
}

/// Build the Storage & System Health / System Doctor page.
pub fn build_storage_doctor_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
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
            .label("Storage, Health & System Doctor")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Live Fedora diagnostics, orphaned Flatpak data cleaner, runtime deduplication & reversible desktop handoff.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    hdr_row.append(&title_col);

    let fixit_btn = gtk4::Button::builder()
        .label("Fix-It Assistant")
        .tooltip_text("Launch guided Fedora recovery workflows")
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_f = Rc::clone(ctx);
        fixit_btn.connect_clicked(move |_| open_fixit_hub_dialog(&ctx_f));
    }
    hdr_row.append(&fixit_btn);

    let rescan_btn = gtk4::Button::builder()
        .label("Re-Scan System")
        .icon_name("view-refresh-symbolic")
        .valign(gtk4::Align::Center)
        .build();
    hdr_row.append(&rescan_btn);
    outer.append(&hdr_row);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();
    outer.append(&body);

    let run_scan: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let body = body.clone();
        let rescan_btn = rescan_btn.clone();

        Rc::new(move || {
            while let Some(ch) = body.first_child() {
                body.remove(&ch);
            }
            let sp_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(10)
                .halign(gtk4::Align::Center)
                .margin_top(24)
                .build();
            sp_box.append(&gtk4::Spinner::builder().spinning(true).build());
            sp_box.append(&gtk4::Label::new(Some(
                "Probing Fedora host layout, ~/.var/app residuals, GPG keyrings & desktop coexistence…",
            )));
            body.append(&sp_box);
            rescan_btn.set_sensitive(false);

            let ctx_weak = Rc::downgrade(&ctx);
            let body_weak = body.downgrade();
            let btn_weak = rescan_btn.downgrade();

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

                    DoctorSnapshot {
                        host,
                        orphans,
                        dup_runtimes,
                        gpg,
                        coexistence,
                        locks,
                        needs_restarting,
                    }
                },
                move |snap| {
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

fn render_doctor_snapshot(ctx: &Rc<AppContext>, body: &gtk4::Box, snap: DoctorSnapshot) {
    while let Some(ch) = body.first_child() {
        body.remove(&ch);
    }

    // 1. Live Fedora Host Profile & OS Snapshot Safety
    let host_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Live Fedora Host Profile"))
        .build();

    let os_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(format!(
            "{} {} ({})",
            snap.host.os_name, snap.host.version_id, snap.host.arch
        ))
        .subtitle(format!(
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
        ))
        .build();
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
    host_group.add(&os_row);

    let backends_row = adw::ActionRow::builder().use_markup(false)
        .title("Detected Package & Runtime Backends")
        .subtitle(format!(
            "dnf5daemon: {} · Flatpak: {} · fwupd: {} · bootc: {} · Homebrew: {} · Distrobox: {} · mise: {}",
            yn(snap.host.has_dnf5daemon),
            yn(snap.host.has_flatpak),
            yn(snap.host.has_fwupd),
            yn(snap.host.has_bootc),
            yn(snap.host.has_homebrew),
            yn(snap.host.has_distrobox),
            yn(snap.host.has_mise),
        ))
        .build();
    host_group.add(&backends_row);

    // Honest Btrfs / Split-`/boot` Explanation!
    let (snap_title, snap_sub, snap_badge, snap_css) = match &snap.host.snapshot_support {
        SystemSnapshotSupport::UnsafeSplitBoot {
            root_fstype,
            boot_fstype,
            reason,
        } => (
            format!("OS Rollback Guardrail — Split /boot ({root_fstype} / + {boot_fstype} /boot)"),
            format!(
                "{reason} Boreal intentionally refuses broken OS Btrfs rollback here while still using fast Btrfs CoW reflinks for ~/.var/app app snapshots."
            ),
            "UnsafeSplitBoot (Protected)",
            "pill-warn",
        ),
        SystemSnapshotSupport::NativeAtomicDeployments => (
            "Native Atomic OSTree / bootc Deployments".to_string(),
            "Atomic image rollbacks and deployment pinning are natively supported.".to_string(),
            "Atomic Native",
            "pill-safe",
        ),
        SystemSnapshotSupport::VerifiedUnifiedBtrfs {
            snapper_config,
            has_grub_btrfs,
        } => (
            format!("Verified Unified Btrfs (snapper: {snapper_config})"),
            format!("grub-btrfs boot sync present: {has_grub_btrfs}"),
            "Unified Btrfs",
            "pill-safe",
        ),
        SystemSnapshotSupport::UnsupportedFilesystem { root_fstype } => (
            format!("OS Rollback Unsupported ({root_fstype})"),
            "Standard filesystem layout without unified root+/boot snapshots; use DNF5 history undo and Flatpak app snapshots.".to_string(),
            "Standard FS",
            "pill-muted",
        ),
    };
    let snap_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&snap_title)
        .subtitle(&snap_sub)
        .build();
    snap_row.add_suffix(&build_pill(snap_badge, snap_css, None));
    host_group.add(&snap_row);

    let gpu_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Hybrid GPU Wake-Prevention Policy")
        .subtitle(format!("{:?}", ctx.gpu_decision))
        .build();
    host_group.add(&gpu_row);
    body.append(&host_group);

    // 2. Live Orphaned `~/.var/app` Residual Directories + `[Clean Selected]`
    let orphan_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Orphaned Flatpak Data (~/.var/app)"))
        .description(gtk4::glib::markup_escape_text("Residual user data directories belonging to Flatpak applications that are no longer installed."))
        .build();

    let total_orphan_bytes: u64 = snap.orphans.iter().map(|o| o.bytes).sum();
    let selected_paths: Rc<RefCell<Vec<(gtk4::CheckButton, PathBuf)>>> =
        Rc::new(RefCell::new(Vec::new()));

    let orphan_hdr_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(format!(
            "{} orphaned folder(s) found ({})",
            snap.orphans.len(),
            format_bytes(total_orphan_bytes)
        ))
        .subtitle("Select residual folders below to reclaim disk space safely.")
        .build();
    let clean_btn = gtk4::Button::builder()
        .label("Clean Selected")
        .valign(gtk4::Align::Center)
        .css_classes(["destructive-action"])
        .sensitive(!snap.orphans.is_empty())
        .build();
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
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&orphan.app_id)
            .subtitle(format!(
                "{} · {} files · {}",
                format_bytes(orphan.bytes),
                orphan.file_count,
                orphan.path.display()
            ))
            .build();
        row.add_prefix(&cb);
        row.add_suffix(&build_pill(&format_bytes(orphan.bytes), "pill-warn", None));
        orphan_group.add(&row);
        selected_paths.borrow_mut().push((cb, orphan.path.clone()));
    }

    {
        let ctx_c = Rc::clone(ctx);
        let sel = Rc::clone(&selected_paths);
        let var_app_root = FlatpakBackend::new().paths().var_app_dir.clone();
        clean_btn.connect_clicked(move |btn| {
            let targets: Vec<PathBuf> = sel
                .borrow()
                .iter()
                .filter(|(cb, _)| cb.is_active())
                .map(|(_, p)| p.clone())
                .collect();
            if targets.is_empty() {
                ctx_c.toast("No orphaned directories selected.");
                return;
            }
            let mut removed = 0usize;
            for p in targets {
                // Strictly verify path stays directly inside ~/.var/app before removing
                if p.parent() == Some(var_app_root.as_path()) && std::fs::remove_dir_all(&p).is_ok()
                {
                    removed += 1;
                }
            }
            btn.set_sensitive(false);
            ctx_c.toast(&format!(
                "Cleaned {removed} orphaned ~/.var/app director(ies)"
            ));
        });
    }
    body.append(&orphan_group);

    // 3. Cross-Scope Duplicate Flatpak Runtime Waste
    let rt_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Cross-Scope Duplicate Flatpak Runtimes"))
        .description(gtk4::glib::markup_escape_text("Runtimes installed in BOTH system (/var/lib/flatpak) and user (~/.local/share/flatpak) scopes."))
        .build();

    let rt_hdr = adw::ActionRow::builder()
        .use_markup(false)
        .title(format!(
            "{} duplicated runtime(s) · {} reclaimable",
            snap.dup_runtimes.duplicates.len(),
            format_bytes(snap.dup_runtimes.total_wasted_bytes)
        ))
        .subtitle("Run unused runtime cleanup across system and user installations.")
        .build();
    let prune_btn = gtk4::Button::builder()
        .label("Clean Unused Runtimes")
        .valign(gtk4::Align::Center)
        .build();
    {
        let ctx_p = Rc::clone(ctx);
        prune_btn.connect_clicked(move |_| {
            let job = ctx_p.start_activity("Clean unused Flatpak runtimes", "flatpak");
            let cw = Rc::downgrade(&ctx_p);
            ctx_p.spawn_bg(
                async move {
                    let fp = FlatpakBackend::new();
                    let _ = fp.uninstall_unused(InstallScope::User).await;
                    fp.uninstall_unused(InstallScope::System)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(ctx) = cw.upgrade() {
                        match res {
                            Ok(_) => {
                                ctx.finish_activity(job, true, "Unused runtimes pruned");
                                ctx.toast("Unused Flatpak runtimes cleaned");
                            }
                            Err(err) => {
                                ctx.finish_activity(job, false, &err);
                                ctx.toast(&format!("Cleanup failed: {err}"));
                            }
                        }
                    }
                },
            );
        });
    }
    rt_hdr.add_suffix(&prune_btn);
    rt_group.add(&rt_hdr);

    for dup in &snap.dup_runtimes.duplicates {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("{}//{}", dup.runtime_id, dup.branch))
            .subtitle(format!(
                "System: {} · User: {}",
                format_bytes(dup.system_bytes),
                format_bytes(dup.user_bytes)
            ))
            .build();
        r.add_suffix(&build_pill(
            &format!("Wasted: {}", format_bytes(dup.wasted_bytes)),
            "pill-warn",
            None,
        ));
        rt_group.add(&r);
    }
    body.append(&rt_group);

    // 4. System Doctor Diagnostics (GPG Keyring, `/system-update`, DNF5 Locks, Needs-Restarting)
    let doc_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("System Doctor Diagnostics"))
        .build();

    let gpg_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Fedora RPM GPG Keyring Health")
        .subtitle(format!(
            "{} keys in {} · {} local keys in {}",
            snap.gpg.fedora_keys.len(),
            snap.gpg.primary_dir.display(),
            snap.gpg.local_keys.len(),
            snap.gpg.fallback_dir.display()
        ))
        .build();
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
    let su_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("/system-update Symlink Check")
        .subtitle(&su_sub)
        .build();
    su_row.add_suffix(&build_pill(su_pill, su_css, None));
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
    let lock_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("DNF5 / RPM Transaction Locks (fcntl F_GETLK)")
        .subtitle(&lock_sub)
        .build();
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
    doc_group.add(&lock_row);

    if let Some(ref nr) = snap.needs_restarting {
        let nr_row = adw::ActionRow::builder()
            .use_markup(false)
            .title("Pending Reboot Check (dnf5 needs-restarting)")
            .subtitle(if nr.reboot_required {
                format!(
                    "Reboot recommended ({} triggering packages/services)",
                    nr.packages.len() + nr.services.len()
                )
            } else {
                "Running kernel and core libraries match installed packages.".to_string()
            })
            .build();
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
        doc_group.add(&nr_row);
    }
    body.append(&doc_group);

    // 5. Reversible Desktop Coexistence Handoff (GNOME Software 51 & KDE Discover 6.8)
    let coex_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Desktop Store Coexistence Handoff (100% Reversible)"))
        .description(gtk4::glib::markup_escape_text("Strictly user-scoped (~/.config) — zero /etc mutation. Original values are backed up in state.db::coexistence_backup."))
        .build();

    let guard = Rc::new(Cell::new(false));

    let sw_gnome = adw::SwitchRow::builder().use_markup(false)
        .title("GNOME Software 51 User Handoff")
        .subtitle(format!(
            "User-masks gnome-software.service & disables duplicate GNOME Overview search hits (unit installed: {})",
            yn(snap.coexistence.gnome_software_unit_installed)
        ))
        .active(snap.coexistence.gnome_software_user_masked)
        .build();
    {
        let ctx_g = Rc::clone(ctx);
        let guard_g = Rc::clone(&guard);
        sw_gnome.connect_active_notify(move |sw| {
            if guard_g.get() {
                return;
            }
            let mgr = CoexistenceManager::new();
            match StateDbBackupStore::open(&ctx_g.paths) {
                Ok(mut store) => {
                    let res = if sw.is_active() {
                        mgr.handoff_gnome(&mut store)
                    } else {
                        mgr.restore_gnome(&mut store)
                    };
                    match res {
                        Ok(()) => ctx_g.toast(if sw.is_active() {
                            "GNOME Software handed off cleanly (reversible)"
                        } else {
                            "GNOME Software restored to original state"
                        }),
                        Err(err) => {
                            guard_g.set(true);
                            sw.set_active(!sw.is_active());
                            guard_g.set(false);
                            ctx_g.toast(&format!("GNOME coexistence toggle failed: {err}"));
                        }
                    }
                }
                Err(err) => ctx_g.toast(&format!("state.db error: {err}")),
            }
        });
    }
    coex_group.add(&sw_gnome);

    let sw_kde = adw::SwitchRow::builder().use_markup(false)
        .title("KDE Discover 6.8 & KRunner Handoff")
        .subtitle(format!(
            "Hides user Discover update notifier & disables duplicate krunner_appstream hits (notifier installed: {})",
            yn(snap.coexistence.kde_discover_notifier_installed)
        ))
        .active(
            snap.coexistence.kde_discover_notifier_hidden
                || snap.coexistence.kde_krunner_appstream_disabled,
        )
        .build();
    {
        let ctx_k = Rc::clone(ctx);
        let guard_k = Rc::clone(&guard);
        sw_kde.connect_active_notify(move |sw| {
            if guard_k.get() {
                return;
            }
            let mgr = CoexistenceManager::new();
            match StateDbBackupStore::open(&ctx_k.paths) {
                Ok(mut store) => {
                    let res = if sw.is_active() {
                        mgr.handoff_kde(&mut store)
                    } else {
                        mgr.restore_kde(&mut store)
                    };
                    match res {
                        Ok(()) => ctx_k.toast(if sw.is_active() {
                            "KDE Discover notifier & KRunner handed off (reversible)"
                        } else {
                            "KDE Discover & KRunner restored cleanly"
                        }),
                        Err(err) => {
                            guard_k.set(true);
                            sw.set_active(!sw.is_active());
                            guard_k.set(false);
                            ctx_k.toast(&format!("KDE coexistence toggle failed: {err}"));
                        }
                    }
                }
                Err(err) => ctx_k.toast(&format!("state.db error: {err}")),
            }
        });
    }
    coex_group.add(&sw_kde);
    body.append(&coex_group);

    // 6. Actionable "Fix-It" Recovery Workflows (All 6 Reconciled Fedora Workflows)
    let fixit_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Actionable Fix-It Recovery Workflows (Fedora-Legal)"))
        .description(gtk4::glib::markup_escape_text("Guided 1-click recovery dialogs for conflicts, disk space, GPG keys, media codecs, blurry Electron Wayland apps, and 404 COPR repos."))
        .build();

    let copr_repos: Vec<String> = Dnf5Backend::scan_repo_files()
        .into_iter()
        .filter(|r| r.id.to_ascii_lowercase().contains("copr"))
        .map(|r| r.id)
        .collect();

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
                display_name: "Electron Flatpak".to_string(),
            },
        ),
        (
            "Broken / 404 COPR Repo After Upgrade",
            "Temporarily disable stale COPR repositories blocking system updates.",
            FixItScenario::BrokenCoprRepo {
                repo_ids: copr_repos,
                error_detail:
                    "Disable broken/404 COPR repositories so Fedora updates continue cleanly."
                        .to_string(),
            },
        ),
    ];

    for (title, sub, scenario) in quick_rows {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(title)
            .subtitle(sub)
            .activatable(true)
            .build();
        row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        let ctx_f = Rc::clone(ctx);
        row.connect_activated(move |_| {
            open_fixit_dialog(&ctx_f, scenario.clone(), FixItCallbacks::default());
        });
        fixit_group.add(&row);
    }

    let hub_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Open All 6 Fix-It Recovery Workflows…")
        .subtitle("Includes Untrusted Repository GPG Key Inspector and guided recovery hub.")
        .activatable(true)
        .build();
    hub_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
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
