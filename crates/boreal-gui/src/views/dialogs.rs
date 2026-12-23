// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Standard Desktop Application Dialogs for Boreal (Jrixalo Design System v2.0.1):
//! - **Preferences & Software Sources (`Ctrl+,`)**: Searchable 4-page `adw::PreferencesDialog`
//!   covering Appearance & Theme (`System` / `Dark` / `Light`), Startup Workspace Mode, Status Bar,
//!   Catalog & Media Cache management, GitHub repository sources, live Flatpak Remotes, live
//!   Fedora/DNF5 Repositories, Two-Lane Update / Workstation Environment diagnostics, and
//!   Legal & Privacy.
//! - **Keyboard Shortcuts (`Ctrl+?` / `Ctrl+/`)**: Filterable Shortcuts reference dialog rendering
//!   sculpted `.jx-kbd` keycap badges across Navigation, Search, Packages, and Window controls.
//! - **About Boreal**: `adw::AboutDialog` with Boreal's custom vector emblem, GPL-3.0-or-later
//!   license, release highlights, and live copyable workstation troubleshooting diagnostics.

use crate::state::{AppContext, NavPage, UiColorScheme};
use crate::views::explore::{host_is_fedora_family, visible_curated_tabs};
use crate::views::fixit::{FixItCallbacks, FixItScenario, open_fixit_dialog};
use crate::views::legal::{LegalSection, open_legal_centre_dialog};
use crate::views::power::prompt_sideload_file;
use crate::views::widgets::{
    build_pill, confirm_open_external_url, jx_section_overline, plain_action_row,
    plain_alert_dialog, plain_expander_row, plain_pref_group, plain_switch_row, present_jx_dialog,
};
use boreal_backends::{Dnf5Backend, FlatpakBackend, HostProbe, RepoDescriptor};
use boreal_core::InstallScope;
use boreal_core::github_sources::{
    GitHubRepoSource, GitHubRepoStore, now_unix, parse_github_repo_input,
};
use boreal_core::legal::COPYRIGHT_NOTICE;
use boreal_core::privacy::sanitize_diagnostics;
use boreal_media::GpuRenderDecision;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Present the 4-page Preferences & Software Sources dialog (`Ctrl+,`), optionally opening
/// directly on `"appearance"`, `"sources"`, `"system"` or `"legal"`.
pub fn open_preferences_dialog(ctx: &Rc<AppContext>, initial_page: Option<&str>) {
    let prefs = adw::PreferencesDialog::builder()
        .title("Preferences & Software Sources")
        .search_enabled(true)
        .content_width(740)
        .content_height(520)
        .build();
    prefs.add_css_class("jx");

    // ==================== Page 1: Appearance & Interface ====================
    let page_appearance = adw::PreferencesPage::builder()
        .name("appearance")
        .title("Appearance")
        .icon_name("boreal-sliders-symbolic")
        .build();

    let grp_theme = plain_pref_group(
        "Color Palette & Appearance",
        Some(
            "Jrixalo Design System JX flat palette (Coral & Cream dark, Warm Paper light), following your desktop",
        ),
    );

    let current_scheme = ctx.ui_settings.borrow().color_scheme;
    let mut anchor_check: Option<gtk4::CheckButton> = None;

    for scheme in [
        UiColorScheme::System,
        UiColorScheme::Dark,
        UiColorScheme::Light,
    ] {
        let subtitle = match scheme {
            UiColorScheme::System => "Automatically match your desktop dark or light appearance",
            UiColorScheme::Dark => "Warm charcoal surfaces with cream text",
            UiColorScheme::Light => "Warm paper light surfaces with dark text",
        };
        let row = plain_action_row(scheme.label(), Some(subtitle));
        row.add_prefix(&gtk4::Image::from_icon_name(scheme.icon_name()));

        let check = gtk4::CheckButton::builder()
            .valign(gtk4::Align::Center)
            .active(current_scheme == scheme)
            .build();
        check.update_property(&[gtk4::accessible::Property::Label(scheme.label())]);
        if let Some(ref first) = anchor_check {
            check.set_group(Some(first));
        } else {
            anchor_check = Some(check.clone());
        }

        let ctx_t = Rc::clone(ctx);
        check.connect_toggled(move |btn| {
            if btn.is_active() {
                ctx_t.set_color_scheme(scheme);
            }
        });

        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        grp_theme.add(&row);
    }
    page_appearance.add(&grp_theme);

    let grp_workspace = plain_pref_group(
        "Workspace & Chrome",
        Some("Configure progressive disclosure defaults and window status chrome"),
    );

    let settings_snap = ctx.ui_settings.borrow().clone();
    let sw_power = plain_switch_row(
        "Start in Power & Developer Mode",
        Some(
            "Show CLI & Dev Tools, History & Recovery, Blueprints, and canonical IDs automatically",
        ),
        settings_snap.default_power_mode,
    );
    sw_power.add_prefix(&gtk4::Image::from_icon_name("boreal-terminal-symbolic"));
    {
        let ctx_p = Rc::clone(ctx);
        sw_power.connect_active_notify(move |sw| {
            let active = sw.is_active();
            {
                let mut st = ctx_p.ui_settings.borrow_mut();
                st.default_power_mode = active;
                let _ = st.save_for_paths(&ctx_p.paths);
            }
            if ctx_p.is_power_mode() != active
                && let Some(win) = ctx_p.window()
            {
                let _ = gtk4::prelude::WidgetExt::activate_action(&win, "win.toggle-mode", None);
            }
        });
    }
    grp_workspace.add(&sw_power);

    let sw_status = plain_switch_row(
        "Show Bottom Status & Telemetry Bar",
        Some("Display live catalog counts, active package backends, and job activity telemetry"),
        settings_snap.show_status_bar,
    );
    sw_status.add_prefix(&gtk4::Image::from_icon_name("boreal-activity-symbolic"));
    {
        let ctx_sb = Rc::clone(ctx);
        sw_status.connect_active_notify(move |sw| {
            ctx_sb.set_status_bar_visible(sw.is_active());
        });
    }
    grp_workspace.add(&sw_status);

    // Default Explore landing tab (curated tabs + synthetic Categories tab).
    let is_fedora_host = host_is_fedora_family(ctx);
    let tab_ids: Vec<String> = {
        let mut ids: Vec<String> =
            visible_curated_tabs(&ctx.curated_tabs.borrow(), true, is_fedora_host)
                .into_iter()
                .map(|tab| tab.id)
                .collect();
        ids.push("categories".to_string());
        ids
    };
    let tab_labels: Vec<String> = {
        let mut labels: Vec<String> =
            visible_curated_tabs(&ctx.curated_tabs.borrow(), true, is_fedora_host)
                .into_iter()
                .map(|tab| tab.title)
                .collect();
        labels.push("Categories".to_string());
        labels
    };
    let tab_model =
        gtk4::StringList::new(&tab_labels.iter().map(String::as_str).collect::<Vec<_>>());
    let current_tab = settings_snap.default_explore_tab.clone();
    let initial_sel = tab_ids
        .iter()
        .position(|id| *id == current_tab)
        .map(|i| i as u32)
        .unwrap_or(0);
    let tab_dropdown = gtk4::DropDown::builder()
        .model(&tab_model)
        .selected(initial_sel)
        .valign(gtk4::Align::Center)
        .tooltip_text("Tab Explore opens on")
        .build();
    tab_dropdown.update_property(&[gtk4::accessible::Property::Label("Default Explore tab")]);
    let default_tab_row = plain_action_row(
        "Open Explore On",
        Some("Choose which tab the storefront shows at launch"),
    );
    default_tab_row.add_prefix(&gtk4::Image::from_icon_name("boreal-explore-symbolic"));
    default_tab_row.add_suffix(&tab_dropdown);
    {
        let ctx_dt = Rc::clone(ctx);
        let ids_c = tab_ids.clone();
        tab_dropdown.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(id) = ids_c.get(idx) {
                let mut st = ctx_dt.ui_settings.borrow_mut();
                st.default_explore_tab = id.clone();
                let _ = st.save_for_paths(&ctx_dt.paths);
            }
        });
    }
    grp_workspace.add(&default_tab_row);
    page_appearance.add(&grp_workspace);

    let grp_cache = plain_pref_group(
        "Catalog Index & Media Cache",
        Some("Read-only SQLite FTS5 catalog and bounded off-thread icon cache"),
    );

    let catalog_sub = ctx
        .catalog
        .borrow()
        .as_ref()
        .and_then(|db| db.catalog_stats().ok())
        .map(|s| {
            let gen_tag = s
                .generation
                .map(|g| format!("generation g{g}"))
                .unwrap_or_else(|| "active index".to_string());
            format!(
                "{} apps · {} packages · {} CLI binaries ({gen_tag})",
                s.apps_count, s.packages_count, s.binaries_count
            )
        })
        .unwrap_or_else(|| "Local catalog has not been built yet".to_string());

    let row_catalog = plain_action_row("Software Catalog Database", Some(&catalog_sub));
    row_catalog.add_prefix(&gtk4::Image::from_icon_name("boreal-storage-symbolic"));
    let sync_now_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .child(
            &adw::ButtonContent::builder()
                .icon_name("boreal-sync-symbolic")
                .label("Sync Now")
                .build(),
        )
        .build();
    {
        let ctx_s = Rc::clone(ctx);
        sync_now_btn.connect_clicked(move |_| {
            ctx_s.trigger_catalog_sync();
        });
    }
    row_catalog.add_suffix(&sync_now_btn);
    grp_cache.add(&row_catalog);

    let tex_count = ctx.texture_cache_len();
    let media_dir = ctx.paths.cache_dir.join("media");
    let row_tex = plain_action_row(
        "Decoded Icon Texture Cache",
        Some(&format!(
            "{tex_count} textures in RAM · disk cache at {}",
            media_dir.display()
        )),
    );
    row_tex.add_prefix(&gtk4::Image::from_icon_name("boreal-palette-symbolic"));
    row_tex.set_title_lines(1);
    let clear_tex_btn = gtk4::Button::builder()
        .label("Clear RAM Cache")
        .valign(gtk4::Align::Center)
        .sensitive(tex_count > 0)
        .build();
    {
        let ctx_c = Rc::clone(ctx);
        let row_w = row_tex.downgrade();
        let media_path = media_dir.display().to_string();
        clear_tex_btn.connect_clicked(move |btn| {
            let cleared = ctx_c.clear_texture_cache();
            btn.set_sensitive(false);
            if let Some(r) = row_w.upgrade() {
                r.set_subtitle(&format!("0 textures in RAM · disk cache at {media_path}"));
            }
            ctx_c.toast(&format!("Cleared {cleared} cached icon textures"));
        });
    }
    row_tex.add_suffix(&clear_tex_btn);
    grp_cache.add(&row_tex);

    let sw_autosync = plain_switch_row(
        "Sync Catalog on Start",
        Some("Refresh the local index once after launch (uses network briefly)"),
        settings_snap.auto_sync_on_start,
    );
    sw_autosync.add_prefix(&gtk4::Image::from_icon_name("boreal-sync-symbolic"));
    {
        let ctx_as = Rc::clone(ctx);
        sw_autosync.connect_active_notify(move |sw| {
            let mut st = ctx_as.ui_settings.borrow_mut();
            st.auto_sync_on_start = sw.is_active();
            let _ = st.save_for_paths(&ctx_as.paths);
        });
    }
    grp_cache.add(&sw_autosync);

    let sw_libs = plain_switch_row(
        "Include Libraries in Search",
        Some("Show library and runtime packages in search results and category counts"),
        settings_snap.search_include_libraries,
    );
    sw_libs.add_prefix(&gtk4::Image::from_icon_name("boreal-library-symbolic"));
    {
        let ctx_sl = Rc::clone(ctx);
        sw_libs.connect_active_notify(move |sw| {
            let mut st = ctx_sl.ui_settings.borrow_mut();
            st.search_include_libraries = sw.is_active();
            let _ = st.save_for_paths(&ctx_sl.paths);
        });
    }
    grp_cache.add(&sw_libs);

    let row_disk_cache = plain_action_row(
        "Downloaded Icon & Image Cache",
        Some(&format!("On-disk media cache at {}", media_dir.display())),
    );
    row_disk_cache.add_prefix(&gtk4::Image::from_icon_name("boreal-trash-symbolic"));
    let clear_disk_btn = gtk4::Button::builder()
        .label("Clear Disk Cache")
        .valign(gtk4::Align::Center)
        .build();
    let media_dir_c = media_dir.clone();
    let row_disk_w = row_disk_cache.downgrade();
    {
        let ctx_dc = Rc::clone(ctx);
        clear_disk_btn.connect_clicked(move |_| {
            let dir = media_dir_c.clone();
            let row_w = row_disk_w.clone();
            ctx_dc.spawn_bg(
                async move {
                    match tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
                        let mut freed: u64 = 0;
                        if dir.is_dir() {
                            for entry in std::fs::read_dir(&dir)? {
                                let entry = entry?;
                                let path = entry.path();
                                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                                if path.is_dir() {
                                    std::fs::remove_dir_all(&path)?;
                                } else {
                                    std::fs::remove_file(&path)?;
                                }
                                freed = freed.saturating_add(size);
                            }
                        }
                        Ok(freed)
                    })
                    .await
                    {
                        Ok(Ok(freed)) => Ok(freed),
                        Ok(Err(e)) => Err(format!("Disk cache cleanup failed: {e}")),
                        Err(e) => Err(format!("Disk cache cleanup task failed: {e}")),
                    }
                },
                {
                    let msg_dir = media_dir_c.display().to_string();
                    move |res| {
                        if let Some(r) = row_w.upgrade() {
                            match &res {
                                Ok(freed) => r.set_subtitle(&format!(
                                    "Cache cleared — {freed} bytes reclaimed · {msg_dir}"
                                )),
                                Err(err) => r.set_subtitle(&err.to_string()),
                            }
                        }
                    }
                },
            );
        });
    }
    row_disk_cache.add_suffix(&clear_disk_btn);
    grp_cache.add(&row_disk_cache);

    page_appearance.add(&grp_cache);
    prefs.add(&page_appearance);

    // ==================== Page 2: Software Sources ====================
    let page_sources = adw::PreferencesPage::builder()
        .name("sources")
        .title("Sources")
        .icon_name("boreal-repo-symbolic")
        .build();

    // GitHub repository sources (owner/repo or GitHub URLs).
    let grp_github = plain_pref_group(
        "GitHub Repositories",
        Some(
            "Bundled curated GitHub repositories are listed by default; add your own by owner/repo or GitHub URL. Sources are stored locally in ~/.config/boreal/github-repos.json; no network request is made when adding or listing them.",
        ),
    );
    let add_github_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .tooltip_text("Add a GitHub repository source by owner/repo or GitHub URL")
        .child(
            &adw::ButtonContent::builder()
                .icon_name("boreal-plus-symbolic")
                .label("Add GitHub Repo…")
                .build(),
        )
        .build();
    add_github_btn.update_property(&[gtk4::accessible::Property::Label(
        "Add GitHub repository source",
    )]);
    grp_github.set_header_suffix(Some(&add_github_btn));
    let github_rows: Rc<RefCell<Vec<gtk4::Widget>>> = Rc::new(RefCell::new(Vec::new()));
    populate_github_repos_group(ctx, &grp_github, &github_rows);
    page_sources.add(&grp_github);
    {
        let ctx_gh = Rc::clone(ctx);
        let grp_weak = grp_github.downgrade();
        let rows = Rc::clone(&github_rows);
        add_github_btn.connect_clicked(move |_| {
            open_add_github_repo_dialog(&ctx_gh, grp_weak.clone(), Rc::clone(&rows));
        });
    }

    let grp_flatpak = plain_pref_group(
        "Flatpak Remotes",
        Some("Sandboxed application repositories configured across user and system scopes"),
    );
    let add_remote_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .tooltip_text("Inspect and add a local .flatpakrepo or package file")
        .child(
            &adw::ButtonContent::builder()
                .icon_name("boreal-plus-symbolic")
                .label("Add Remote…")
                .build(),
        )
        .build();
    {
        let ctx_ar = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        add_remote_btn.connect_clicked(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            prompt_sideload_file(&ctx_ar);
        });
    }
    grp_flatpak.set_header_suffix(Some(&add_remote_btn));

    let fp_loading_row = plain_action_row(
        "Scanning Flatpak remotes…",
        Some("Reading user and system OSTree configurations"),
    );
    let fp_spin = gtk4::Spinner::builder()
        .spinning(true)
        .valign(gtk4::Align::Center)
        .build();
    fp_loading_row.add_prefix(&fp_spin);
    grp_flatpak.add(&fp_loading_row);
    page_sources.add(&grp_flatpak);

    let grp_rpm = plain_pref_group(
        "Fedora & RPM Repositories",
        Some("Native DNF5 package sources configured in /etc/yum.repos.d"),
    );
    let codecs_btn = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .tooltip_text("Configure Cisco OpenH264 and Fedora Workstation third-party repositories")
        .child(
            &adw::ButtonContent::builder()
                .icon_name("boreal-media-symbolic")
                .label("Third-Party Setup…")
                .build(),
        )
        .build();
    {
        let ctx_mc = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        codecs_btn.connect_clicked(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            open_fixit_dialog(
                &ctx_mc,
                FixItScenario::MediaCodecsAndThirdParty { context_note: None },
                FixItCallbacks::default(),
            );
        });
    }
    grp_rpm.set_header_suffix(Some(&codecs_btn));

    let rpm_loading_row = plain_action_row(
        "Scanning DNF5 repositories…",
        Some("Inspecting /etc/yum.repos.d/*.repo"),
    );
    let rpm_spin = gtk4::Spinner::builder()
        .spinning(true)
        .valign(gtk4::Align::Center)
        .build();
    rpm_loading_row.add_prefix(&rpm_spin);
    grp_rpm.add(&rpm_loading_row);
    page_sources.add(&grp_rpm);
    prefs.add(&page_sources);

    // Load Flatpak & RPM repositories asynchronously off the GTK main thread.
    {
        let grp_fp_w = grp_flatpak.downgrade();
        let fp_load_w = fp_loading_row.downgrade();
        let grp_rpm_w = grp_rpm.downgrade();
        let rpm_load_w = rpm_loading_row.downgrade();
        let ctx_w = Rc::downgrade(ctx);
        let prefs_w = prefs.downgrade();

        ctx.spawn_bg(
            async move {
                tokio::task::spawn_blocking(|| {
                    let fp_remotes = FlatpakBackend::new()
                        .list_remotes_sync()
                        .unwrap_or_default();
                    let rpm_repos = Dnf5Backend::scan_repo_files();
                    (fp_remotes, rpm_repos)
                })
                .await
                .unwrap_or_default()
            },
            move |(fp_remotes, rpm_repos)| {
                let Some(ctx) = ctx_w.upgrade() else {
                    return;
                };
                let prefs_opt = prefs_w.upgrade();
                if let Some(grp) = grp_fp_w.upgrade() {
                    if let Some(lrow) = fp_load_w.upgrade() {
                        grp.remove(&lrow);
                    }
                    populate_flatpak_remotes_group(&ctx, prefs_opt.as_ref(), &grp, &fp_remotes);
                }
                if let Some(grp) = grp_rpm_w.upgrade() {
                    if let Some(lrow) = rpm_load_w.upgrade() {
                        grp.remove(&lrow);
                    }
                    populate_rpm_repos_group(&ctx, prefs_opt.as_ref(), &grp, &rpm_repos);
                }
            },
        );
    }

    // ==================== Page 3: System & Updates ====================
    let page_system = adw::PreferencesPage::builder()
        .name("system")
        .title("Updates")
        .icon_name("boreal-updates-symbolic")
        .build();

    let grp_lanes = plain_pref_group(
        "Two-Lane Update Architecture",
        Some("Prevents mid-session desktop crashes by separating live apps from core OS libraries"),
    );

    let lane1_row = plain_action_row(
        "Lane 1 · Instant Live Updates",
        Some(
            "Flatpaks, AppImages, Homebrew/mise tools, and safe leaf RPMs apply immediately online",
        ),
    );
    lane1_row.add_prefix(&gtk4::Image::from_icon_name("boreal-check-symbolic"));
    lane1_row.add_suffix(&build_pill("Live", "pill-safe", Some("Applies live")));
    lane1_row.set_activatable(true);
    lane1_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_u = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        lane1_row.connect_activated(move |_| {
            if let Some(pg) = prefs_w.upgrade() {
                pg.close();
            }
            ctx_u.navigate_to_page(NavPage::Updates);
        });
    }
    grp_lanes.add(&lane1_row);

    let lane2_row = plain_action_row(
        "Lane 2 · Reboot-Staged System & Firmware",
        Some(
            "Kernel, glibc, systemd, Mesa/GPU drivers, bootc images, and fwupd stage across reboot",
        ),
    );
    lane2_row.add_prefix(&gtk4::Image::from_icon_name("boreal-reboot-symbolic"));
    lane2_row.add_suffix(&build_pill("Reboot", "pill-warn", Some("Staged on reboot")));
    lane2_row.set_activatable(true);
    lane2_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_u = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        lane2_row.connect_activated(move |_| {
            if let Some(pg) = prefs_w.upgrade() {
                pg.close();
            }
            ctx_u.navigate_to_page(NavPage::Updates);
        });
    }
    grp_lanes.add(&lane2_row);

    // Cancel a staged offline upgrade (sudo dnf5 offline-upgrade clean).
    let cancel_offline_row = plain_action_row(
        "Cancel Staged Offline Update",
        Some("Clear a staged dnf5 offline upgrade that has not applied yet"),
    );
    cancel_offline_row.add_prefix(&gtk4::Image::from_icon_name("boreal-close-symbolic"));
    let cancel_offline_btn = gtk4::Button::builder()
        .label("Clean Staged")
        .valign(gtk4::Align::Center)
        .tooltip_text("Run sudo dnf5 offline-upgrade clean")
        .build();
    {
        let ctx_co = Rc::clone(ctx);
        let btn_w = cancel_offline_btn.downgrade();
        cancel_offline_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let sudo = ctx_co.sudo();
            let cw = Rc::downgrade(&ctx_co);
            let bw = btn_w.clone();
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
                            Ok(_) => ctx.toast("Cleared staged offline update"),
                            Err(crate::sudo_askpass::SudoCaptureError::Canceled) => {
                                ctx.toast("Canceled authentication");
                            }
                            Err(err) => ctx.toast(&format!("Could not clean staged update: {err}")),
                        }
                    }
                },
            );
        });
    }
    cancel_offline_row.add_suffix(&cancel_offline_btn);
    grp_lanes.add(&cancel_offline_row);
    page_system.add(&grp_lanes);

    let grp_env = plain_pref_group(
        "Workstation Hardware & Desktop Integration",
        Some("Detected Fedora topology, hybrid GPU render policy, and store coexistence"),
    );

    let gpu_sub = match &ctx.gpu_decision {
        GpuRenderDecision::SystemDefault => {
            "System Default (GSK hardware renderer active; single-GPU or primary dGPU)".to_string()
        }
        GpuRenderDecision::UserOverride => {
            "User environment override (GSK_RENDERER / BOREAL_GPU_POLICY honored)".to_string()
        }
        GpuRenderDecision::ForceGlNoVulkan { reason } => {
            format!("Hybrid GPU sleep protection active ({reason} -> OpenGL on iGPU)")
        }
    };
    let gpu_row = plain_action_row("GTK4 Graphics & Power Policy", Some(&gpu_sub));
    gpu_row.add_prefix(&gtk4::Image::from_icon_name("boreal-gpu-symbolic"));
    gpu_row.add_suffix(&build_pill("0 Idle RAM", "pill-safe", None));
    grp_env.add(&gpu_row);

    let host_row = plain_action_row(
        "Fedora Host Topology",
        Some("Probing filesystem layout and /boot capacity…"),
    );
    host_row.add_prefix(&gtk4::Image::from_icon_name("boreal-wayland-symbolic"));
    grp_env.add(&host_row);

    {
        let host_row_w = host_row.downgrade();
        ctx.spawn_bg(async move { HostProbe::detect().await }, move |profile| {
            if let Some(r) = host_row_w.upgrade() {
                let session = if profile.is_wayland { "Wayland" } else { "X11" };
                r.set_subtitle(&format!(
                    "{} {} ({}) · {:?} · {} ({session})",
                    profile.os_name,
                    profile.version_id,
                    profile.arch,
                    profile.mode,
                    profile.desktop
                ));
            }
        });
    }

    let doctor_row = plain_action_row(
        "Desktop Store Coexistence & System Doctor",
        Some("Manage GNOME Software / KDE Discover handoff, orphan cleanup, and repo locks"),
    );
    doctor_row.add_prefix(&gtk4::Image::from_icon_name("boreal-doctor-symbolic"));
    doctor_row.set_activatable(true);
    doctor_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_nav = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        doctor_row.connect_activated(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            ctx_nav.navigate_to_page(NavPage::StorageHealth);
        });
    }
    grp_env.add(&doctor_row);
    page_system.add(&grp_env);
    prefs.add(&page_system);

    // ==================== Page 4: Legal & Privacy ====================
    let page_legal = adw::PreferencesPage::builder()
        .name("legal")
        .title("Legal & Privacy")
        .icon_name("boreal-doc-symbolic")
        .build();

    let grp_legal = plain_pref_group(
        "Legal & Privacy Centre",
        Some(
            "Privacy Policy, Terms of Use, GPL-3.0-or-later licence, third-party licence explorer, warranty disclaimers, trademark notices, security reporting, data management and sanitised diagnostics",
        ),
    );
    let open_centre_row = plain_action_row(
        "Open Legal & Privacy Centre",
        Some(
            "Overview, policies, licences, data controls and diagnostic export in one native window",
        ),
    );
    open_centre_row.add_prefix(&gtk4::Image::from_icon_name("boreal-doc-symbolic"));
    open_centre_row.set_activatable(true);
    open_centre_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_l = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        open_centre_row.connect_activated(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            open_legal_centre_dialog(&ctx_l, None);
        });
    }
    grp_legal.add(&open_centre_row);

    for (title, subtitle, section) in [
        (
            "Privacy Policy",
            "Local processing, external connections, retention, data deletion and your choices",
            LegalSection::Privacy,
        ),
        (
            "Third-Party Licence Explorer",
            "Offline searchable dependency licences, SPDX expressions and attribution",
            LegalSection::ThirdParty,
        ),
        (
            "Data Management & Diagnostics",
            "Local storage usage, safe cache cleanup, sanitised diagnostic preview and export",
            LegalSection::Data,
        ),
    ] {
        let row = plain_action_row(title, Some(subtitle));
        row.add_prefix(&gtk4::Image::from_icon_name(section.icon()));
        row.set_activatable(true);
        row.add_suffix(&gtk4::Image::from_icon_name(
            "boreal-chevron-right-symbolic",
        ));
        let ctx_l = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        row.connect_activated(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            open_legal_centre_dialog(&ctx_l, Some(section.id()));
        });
        grp_legal.add(&row);
    }
    let legal_footer = plain_action_row(
        "Software Licence & Copyright",
        Some(
            "GNU General Public License v3.0 or later · Copyright © 2026 Jrixalo · Boreal™ / Jrixalo™ trademarks",
        ),
    );
    legal_footer.add_prefix(&gtk4::Image::from_icon_name("boreal-verified-symbolic"));
    legal_footer.set_activatable(true);
    legal_footer.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let ctx_l = Rc::clone(ctx);
        let prefs_w = prefs.downgrade();
        legal_footer.connect_activated(move |_| {
            if let Some(p) = prefs_w.upgrade() {
                p.close();
            }
            open_legal_centre_dialog(&ctx_l, Some(LegalSection::License.id()));
        });
    }
    grp_legal.add(&legal_footer);
    page_legal.add(&grp_legal);
    prefs.add(&page_legal);

    if let Some(page_name) = initial_page {
        prefs.set_visible_page_name(page_name);
    }

    let parent = ctx.window_widget();
    prefs.present(parent.as_ref());
}

type GitHubRows = Rc<RefCell<Vec<gtk4::Widget>>>;

fn clear_github_rows(grp: &adw::PreferencesGroup, rows: &GitHubRows) {
    for row in rows.borrow_mut().drain(..) {
        grp.remove(&row);
    }
}

fn populate_github_repos_group(
    ctx: &Rc<AppContext>,
    grp: &adw::PreferencesGroup,
    rows: &GitHubRows,
) {
    clear_github_rows(grp, rows);
    let store = GitHubRepoStore::load_for_paths(&ctx.paths);
    let repos: Vec<GitHubRepoSource> = store.list().into_iter().cloned().collect();
    if repos.is_empty() {
        let empty = plain_action_row(
            "No GitHub repositories added",
            Some(
                "Use 'Add GitHub Repo…' to add a repository by owner/repo or GitHub URL as a source",
            ),
        );
        empty.add_prefix(&gtk4::Image::from_icon_name("boreal-info-symbolic"));
        grp.add(&empty);
        rows.borrow_mut()
            .push(empty.clone().upcast::<gtk4::Widget>());
        return;
    }

    for repo in repos {
        let subtitle = if repo.category.trim().is_empty() {
            repo.url.clone()
        } else {
            format!("{} · {}", repo.url, repo.category)
        };
        let row = plain_action_row(&repo.full_name, Some(&subtitle));
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-repo-symbolic"));
        row.set_title_lines(1);
        row.set_subtitle_lines(1);

        let open_btn = gtk4::Button::builder()
            .icon_name("boreal-external-symbolic")
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Open {} on GitHub", repo.full_name))
            .css_classes(["flat"])
            .build();
        open_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open {} on GitHub",
            repo.full_name
        ))]);
        {
            let ctx_c = Rc::clone(ctx);
            let url = repo.url.clone();
            open_btn.connect_clicked(move |_| confirm_open_external_url(&ctx_c, &url));
        }

        let remove_btn = gtk4::Button::builder()
            .icon_name("boreal-trash-symbolic")
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Remove GitHub source {}", repo.full_name))
            .css_classes(["flat"])
            .build();
        remove_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Remove GitHub source {}",
            repo.full_name
        ))]);
        {
            let ctx_c = Rc::clone(ctx);
            let grp_w = grp.downgrade();
            let rows_c = Rc::clone(rows);
            let repo_c = repo.clone();
            remove_btn.connect_clicked(move |_| {
                let body = format!(
                    "Remove {} from Boreal's configured GitHub sources?\n\nThis only removes the local source entry from ~/.config/boreal/github-repos.json. It does not modify, uninstall or delete anything on GitHub or in any installed application.",
                    repo_c.full_name
                );
                let dlg = plain_alert_dialog("Remove GitHub Repository Source?", &body);
                dlg.add_response("cancel", "Cancel");
                dlg.add_response("remove", "Remove Source");
                dlg.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                dlg.set_default_response(Some("cancel"));
                dlg.set_close_response("cancel");
                let ctx_d = Rc::clone(&ctx_c);
                let grp_d = grp_w.clone();
                let rows_d = Rc::clone(&rows_c);
                let name = repo_c.full_name.clone();
                let parent = ctx_d
                    .window_widget()
                    .unwrap_or_else(|| ctx_d.nav_view.clone().upcast::<gtk4::Widget>());
                dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
                    if resp != "remove" {
                        return;
                    }
                    let mut store = GitHubRepoStore::load_for_paths(&ctx_d.paths);
                    let result = store.remove_input(&name).and_then(|removed| {
                        store.save_for_paths(&ctx_d.paths).map(|_| removed)
                    });
                    match result {
                        Ok(removed) => {
                            if let Some(g) = grp_d.upgrade() {
                                populate_github_repos_group(&ctx_d, &g, &rows_d);
                            }
                            ctx_d.toast(&format!(
                                "Removed GitHub repository source {}",
                                removed.full_name
                            ));
                        }
                        Err(err) => {
                            ctx_d.toast(&format!("Could not remove GitHub source: {err}"));
                        }
                    }
                });
            });
        }

        let sw = gtk4::Switch::builder()
            .active(repo.enabled)
            .valign(gtk4::Align::Center)
            .tooltip_text(format!(
                "Enable or disable GitHub source {}",
                repo.full_name
            ))
            .build();
        sw.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Toggle GitHub source {}",
            repo.full_name
        ))]);
        {
            let ctx_c = Rc::clone(ctx);
            let repo_c = repo.clone();
            sw.connect_state_set(move |_sw, want_enabled| {
                let mut store = GitHubRepoStore::load_for_paths(&ctx_c.paths);
                let result = store
                    .set_enabled_input(&repo_c.full_name, want_enabled)
                    .and_then(|_| store.save_for_paths(&ctx_c.paths));
                match result {
                    Ok(()) => {
                        ctx_c.toast(&format!(
                            "{} GitHub repository source {}",
                            if want_enabled { "Enabled" } else { "Disabled" },
                            repo_c.full_name
                        ));
                        glib::Propagation::Proceed
                    }
                    Err(err) => {
                        ctx_c.toast(&format!("Could not update GitHub source: {err}"));
                        glib::Propagation::Stop
                    }
                }
            });
        }

        row.add_suffix(&open_btn);
        row.add_suffix(&remove_btn);
        row.add_suffix(&sw);
        grp.add(&row);
        rows.borrow_mut().push(row.clone().upcast::<gtk4::Widget>());
    }
}

fn open_add_github_repo_dialog(
    ctx: &Rc<AppContext>,
    grp: glib::WeakRef<adw::PreferencesGroup>,
    rows: GitHubRows,
) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(18)
        .margin_bottom(14)
        .margin_start(20)
        .margin_end(20)
        .build();
    body.append(
        &gtk4::Label::builder()
            .label("Enter a GitHub repository as owner/repo or paste its GitHub URL. Examples: Jrixalo/boreal · https://github.com/Jrixalo/boreal")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .max_width_chars(64)
            .css_classes(["jx-editorial"])
            .build(),
    );
    let entry = gtk4::Entry::builder()
        .placeholder_text("owner/repo or https://github.com/owner/repo")
        .hexpand(true)
        .margin_top(4)
        .build();
    entry.update_property(&[gtk4::accessible::Property::Label(
        "GitHub repository owner/repo or URL",
    )]);
    body.append(&entry);
    let feedback = gtk4::Label::builder()
        .label("Enter owner/repo or a GitHub repository URL")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(60)
        .css_classes(["caption", "dim-label"])
        .build();
    body.append(&feedback);

    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(16)
        .margin_end(16)
        .build();
    let cancel_btn = gtk4::Button::builder()
        .label("Cancel")
        .css_classes(["jx-btn-secondary"])
        .build();
    let add_btn = gtk4::Button::builder()
        .label("Add Source")
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    add_btn.update_property(&[gtk4::accessible::Property::Label(
        "Add GitHub repository source",
    )]);
    footer.append(&cancel_btn);
    footer.append(&add_btn);

    let (dialog, _toast_overlay) =
        present_jx_dialog(ctx, "Add GitHub Repository", 520, 260, &body, Some(&footer));
    {
        let dlg_w = dialog.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_w.upgrade() {
                d.close();
            }
        });
    }
    {
        let ctx_v = Rc::clone(ctx);
        let add_w = add_btn.downgrade();
        let feedback_w = feedback.downgrade();
        entry.connect_changed(move |e| {
            let text = e.text();
            let (Some(add_btn), Some(feedback)) = (add_w.upgrade(), feedback_w.upgrade()) else {
                return;
            };
            if text.trim().is_empty() {
                add_btn.set_sensitive(false);
                feedback.set_label("Enter owner/repo or a GitHub repository URL");
                return;
            }
            match parse_github_repo_input(&text, true, now_unix()) {
                Ok(source) => {
                    let exists = GitHubRepoStore::load_for_paths(&ctx_v.paths)
                        .find(&source.full_name)
                        .is_some();
                    if exists {
                        add_btn.set_sensitive(false);
                        feedback.set_label(&format!(
                            "{} is already added as a GitHub source.",
                            source.full_name
                        ));
                    } else {
                        add_btn.set_sensitive(true);
                        feedback.set_label(&format!("Will add: {}", source.url));
                    }
                }
                Err(err) => {
                    add_btn.set_sensitive(false);
                    feedback.set_label(&err.to_string());
                }
            }
        });
    }
    {
        let ctx_a = Rc::clone(ctx);
        let entry_c = entry.clone();
        let dlg_w = dialog.downgrade();
        let grp_w = grp.clone();
        let rows_c = Rc::clone(&rows);
        let feedback_w = feedback.downgrade();
        add_btn.connect_clicked(move |_| {
            let input = entry_c.text().to_string();
            let mut store = GitHubRepoStore::load_for_paths(&ctx_a.paths);
            let result = store
                .add_input(&input, now_unix())
                .and_then(|source| store.save_for_paths(&ctx_a.paths).map(|_| source));
            match result {
                Ok(source) => {
                    if let Some(g) = grp_w.upgrade() {
                        populate_github_repos_group(&ctx_a, &g, &rows_c);
                    }
                    if let Some(d) = dlg_w.upgrade() {
                        d.close();
                    }
                    ctx_a.toast(&format!(
                        "Added GitHub repository source {}",
                        source.full_name
                    ));
                }
                Err(err) => {
                    if let Some(f) = feedback_w.upgrade() {
                        f.set_label(&err.to_string());
                    }
                }
            }
        });
    }
    {
        let add_w = add_btn.downgrade();
        entry.connect_activate(move |_| {
            if let Some(btn) = add_w.upgrade()
                && btn.is_sensitive()
            {
                btn.emit_clicked();
            }
        });
    }
    entry.grab_focus();
}

fn populate_flatpak_remotes_group(
    ctx: &Rc<AppContext>,
    _prefs_dlg: Option<&adw::PreferencesDialog>,
    grp: &adw::PreferencesGroup,
    remotes: &[RepoDescriptor],
) {
    if remotes.is_empty() {
        let empty = plain_action_row(
            "No Flatpak remotes configured",
            Some("Use 'Add Remote…' to configure Flathub or Fedora Flatpaks"),
        );
        empty.add_prefix(&gtk4::Image::from_icon_name("boreal-info-symbolic"));
        grp.add(&empty);
        return;
    }

    for remote in remotes {
        let title = if remote.name.trim().is_empty() || remote.name == remote.id {
            remote.id.clone()
        } else {
            format!("{} ({})", remote.name, remote.id)
        };
        let url = remote.url.as_deref().unwrap_or(if remote.is_oci {
            "OCI Registry"
        } else {
            "OSTree Remote"
        });
        let row = plain_action_row(&title, Some(url));
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-globe-symbolic"));

        let scope_txt = match remote.scope {
            InstallScope::User => "User",
            InstallScope::System => "System",
        };
        row.add_suffix(&build_pill(scope_txt, "pill-muted", None));

        let (st_txt, st_css) = if remote.enabled {
            ("Enabled", "pill-safe")
        } else {
            ("Disabled", "pill-warn")
        };
        let st_pill = build_pill(st_txt, st_css, None);
        row.add_suffix(&st_pill);

        let sw = gtk4::Switch::builder()
            .active(remote.enabled)
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Enable or disable Flatpak remote '{}'", remote.id))
            .build();
        sw.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Toggle Flatpak remote {}",
            remote.id
        ))]);

        let guard = Rc::new(Cell::new(false));
        let guard_c = Rc::clone(&guard);
        let ctx_c = Rc::clone(ctx);
        let pill_w = st_pill.downgrade();
        let remote_id = remote.id.clone();
        let scope = remote.scope;

        sw.connect_state_set(move |switch, want_enabled| {
            if guard_c.get() {
                return glib::Propagation::Proceed;
            }
            switch.set_sensitive(false);
            let sudo = ctx_c.sudo();
            let sw_w = switch.downgrade();
            let pill_done = pill_w.clone();
            let ctx_w = Rc::downgrade(&ctx_c);
            let guard_done = Rc::clone(&guard_c);
            let rid = remote_id.clone();
            let rid_ui = remote_id.clone();

            ctx_c.spawn_bg(
                async move {
                    let scope_flag = match scope {
                        InstallScope::User => "--user",
                        InstallScope::System => "--system",
                    };
                    let state_flag = if want_enabled {
                        "--enable"
                    } else {
                        "--disable"
                    };
                    sudo.run_flatpak_capture(
                        scope,
                        &["remote-modify", scope_flag, state_flag, &rid],
                    )
                    .await
                },
                move |res| {
                    let Some(sw_live) = sw_w.upgrade() else {
                        return;
                    };
                    sw_live.set_sensitive(true);
                    match res {
                        Ok(_) => {
                            sw_live.set_state(want_enabled);
                            if let Some(p) = pill_done.upgrade() {
                                p.set_label(if want_enabled { "Enabled" } else { "Disabled" });
                                p.remove_css_class("pill-safe");
                                p.remove_css_class("pill-warn");
                                p.add_css_class(if want_enabled {
                                    "pill-safe"
                                } else {
                                    "pill-warn"
                                });
                            }
                            if let Some(ctx) = ctx_w.upgrade() {
                                ctx.toast(&format!(
                                    "{} Flatpak remote '{rid_ui}'",
                                    if want_enabled { "Enabled" } else { "Disabled" }
                                ));
                            }
                        }
                        Err(err) => {
                            guard_done.set(true);
                            sw_live.set_active(!want_enabled);
                            sw_live.set_state(!want_enabled);
                            guard_done.set(false);
                            if let Some(ctx) = ctx_w.upgrade() {
                                ctx.toast(&format!("Could not toggle '{rid_ui}': {err}"));
                            }
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });

        row.add_suffix(&sw);
        grp.add(&row);
    }
}

fn populate_rpm_repos_group(
    ctx: &Rc<AppContext>,
    _prefs_dlg: Option<&adw::PreferencesDialog>,
    grp: &adw::PreferencesGroup,
    repos: &[RepoDescriptor],
) {
    if repos.is_empty() {
        let empty = plain_action_row(
            "No DNF5 repository files found",
            Some("Checked /etc/yum.repos.d/*.repo"),
        );
        empty.add_prefix(&gtk4::Image::from_icon_name("boreal-info-symbolic"));
        grp.add(&empty);
        return;
    }

    let (enabled, disabled): (Vec<&RepoDescriptor>, Vec<&RepoDescriptor>) =
        repos.iter().partition(|r| r.enabled);

    for repo in &enabled {
        grp.add(&build_rpm_repo_row(ctx, repo));
    }

    if !disabled.is_empty() {
        let exp = plain_expander_row(
            &format!("Disabled Repositories ({})", disabled.len()),
            Some("Inactive debuginfo, source, testing, or disabled third-party sources"),
        );
        exp.add_prefix(&gtk4::Image::from_icon_name("boreal-repo-symbolic"));
        for repo in disabled.into_iter().take(40) {
            exp.add_row(&build_rpm_repo_row(ctx, repo));
        }
        grp.add(&exp);
    }
}

fn build_rpm_repo_row(ctx: &Rc<AppContext>, repo: &RepoDescriptor) -> adw::ActionRow {
    let title = if repo.name.trim().is_empty() {
        &repo.id
    } else {
        &repo.name
    };
    let endpoint = repo
        .metalink
        .as_deref()
        .or(repo.baseurl_or_url())
        .unwrap_or(&repo.id);
    let sub = format!("{} · {}", repo.id, truncate_middle(endpoint, 58));
    let row = plain_action_row(title, Some(&sub));
    row.add_prefix(&gtk4::Image::from_icon_name(if repo.is_official {
        "boreal-verified-symbolic"
    } else {
        "boreal-package-symbolic"
    }));

    if repo.id.to_ascii_lowercase().contains("copr") {
        row.add_suffix(&build_pill("COPR", "pill-tier4", None));
    } else if repo.is_official {
        row.add_suffix(&build_pill("Official", "pill-tier1", None));
    }

    if repo.gpgcheck == Some(false) {
        row.add_suffix(&build_pill("No GPG", "pill-danger", None));
    }

    let (st_txt, st_css) = if repo.enabled {
        ("Enabled", "pill-safe")
    } else {
        ("Disabled", "pill-muted")
    };
    let st_pill = build_pill(st_txt, st_css, None);
    row.add_suffix(&st_pill);

    let sw = gtk4::Switch::builder()
        .active(repo.enabled)
        .valign(gtk4::Align::Center)
        .tooltip_text(format!(
            "Enable or disable DNF5 repository '{}' via sudo",
            repo.id
        ))
        .build();
    sw.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Toggle DNF5 repository {}",
        repo.id
    ))]);

    let guard = Rc::new(Cell::new(false));
    let guard_c = Rc::clone(&guard);
    let ctx_c = Rc::clone(ctx);
    let pill_w = st_pill.downgrade();
    let repo_id = repo.id.clone();

    sw.connect_state_set(move |switch, want_enabled| {
        if guard_c.get() {
            return glib::Propagation::Proceed;
        }
        switch.set_sensitive(false);
        let sudo = ctx_c.sudo();
        let sw_w = switch.downgrade();
        let pill_done = pill_w.clone();
        let ctx_w = Rc::downgrade(&ctx_c);
        let guard_done = Rc::clone(&guard_c);
        let rid = repo_id.clone();
        let rid_ui = repo_id.clone();

        ctx_c.spawn_bg(
            async move {
                let opt = format!("{rid}.enabled={}", if want_enabled { 1 } else { 0 });
                sudo.run_capture("dnf5", &["config-manager", "setopt", &opt])
                    .await
            },
            move |res| {
                let Some(sw_live) = sw_w.upgrade() else {
                    return;
                };
                sw_live.set_sensitive(true);
                match res {
                    Ok(_) => {
                        sw_live.set_state(want_enabled);
                        if let Some(p) = pill_done.upgrade() {
                            p.set_label(if want_enabled { "Enabled" } else { "Disabled" });
                            p.remove_css_class("pill-safe");
                            p.remove_css_class("pill-muted");
                            p.add_css_class(if want_enabled {
                                "pill-safe"
                            } else {
                                "pill-muted"
                            });
                        }
                        if let Some(ctx) = ctx_w.upgrade() {
                            ctx.toast(&format!(
                                "{} RPM repository '{rid_ui}'",
                                if want_enabled { "Enabled" } else { "Disabled" }
                            ));
                        }
                    }
                    Err(err) => {
                        guard_done.set(true);
                        sw_live.set_active(!want_enabled);
                        sw_live.set_state(!want_enabled);
                        guard_done.set(false);
                        if let Some(ctx) = ctx_w.upgrade() {
                            ctx.toast(&format!("Could not toggle '{rid_ui}': {err}"));
                        }
                    }
                }
            },
        );
        glib::Propagation::Stop
    });

    row.add_suffix(&sw);
    row
}

trait RepoUrlExt {
    fn baseurl_or_url(&self) -> Option<&str>;
}

impl RepoUrlExt for RepoDescriptor {
    fn baseurl_or_url(&self) -> Option<&str> {
        self.url.as_deref().or(self.mirrorlist.as_deref())
    }
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let head: String = chars[..keep].iter().collect();
    format!("{head}…")
}

// ==================== Keyboard Shortcuts Dialog (Ctrl+?) ====================

struct ShortcutSpec {
    group: &'static str,
    title: &'static str,
    keys: &'static [&'static str],
}

const SHORTCUT_SPECS: &[ShortcutSpec] = &[
    ShortcutSpec {
        group: "Navigation",
        title: "Go to Explore / Installed / Updates",
        keys: &["Alt", "1…3"],
    },
    ShortcutSpec {
        group: "Navigation",
        title: "Go to Storage & System Doctor",
        keys: &["Alt", "5"],
    },
    ShortcutSpec {
        group: "Navigation",
        title: "Go to CLI / History / Blueprints (Power Mode)",
        keys: &["Alt", "4 / 6 / 7"],
    },
    ShortcutSpec {
        group: "Navigation",
        title: "Navigate Back in View Stack",
        keys: &["Alt", "←"],
    },
    ShortcutSpec {
        group: "Navigation",
        title: "Navigate Forward in View History",
        keys: &["Alt", "→"],
    },
    ShortcutSpec {
        group: "Navigation",
        title: "Toggle Left Navigation Sidebar",
        keys: &["F9"],
    },
    ShortcutSpec {
        group: "Search & Filtering",
        title: "Focus Global Package & Binary Search",
        keys: &["Ctrl", "K"],
    },
    ShortcutSpec {
        group: "Search & Filtering",
        title: "Clear Active Search & Return to Content",
        keys: &["Esc"],
    },
    ShortcutSpec {
        group: "Packages & Recovery",
        title: "Inspect & Sideload Local Package File",
        keys: &["Ctrl", "O"],
    },
    ShortcutSpec {
        group: "Packages & Recovery",
        title: "Sync Fedora & Flatpak Software Catalog",
        keys: &["Ctrl", "R"],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Open Primary Application Menu",
        keys: &["F10"],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Open Preferences & Software Sources",
        keys: &["Ctrl", ","],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Toggle Standard / Power & Developer Mode",
        keys: &["Ctrl", "Shift", "D"],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Toggle Activity Queue & Live Console Drawer",
        keys: &["Ctrl", "Shift", "Q"],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Show Keyboard Shortcuts",
        keys: &["Ctrl", "?"],
    },
    ShortcutSpec {
        group: "Interface & Window",
        title: "Close Window & Quit",
        keys: &["Ctrl", "Q"],
    },
];

/// Present the filterable JX-styled Keyboard Shortcuts reference dialog (`Ctrl+?`).
pub fn open_shortcuts_dialog(ctx: &Rc<AppContext>) {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();

    outer.append(&jx_section_overline("KEYBOARD NAVIGATION"));

    let filter_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Filter shortcuts (e.g. search, sidebar, power, sideload)…")
        .hexpand(true)
        .build();
    filter_entry.update_property(&[gtk4::accessible::Property::Label(
        "Filter keyboard shortcuts",
    )]);
    outer.append(&filter_entry);

    let groups_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();
    outer.append(&groups_box);

    let render_groups = {
        let groups_w = groups_box.downgrade();
        move |query: &str| {
            let Some(container) = groups_w.upgrade() else {
                return;
            };
            while let Some(c) = container.first_child() {
                container.remove(&c);
            }
            let needle = query.trim().to_ascii_lowercase();
            let group_names = [
                "Navigation",
                "Search & Filtering",
                "Packages & Recovery",
                "Interface & Window",
            ];
            let mut total_shown = 0usize;

            for gname in group_names {
                let matching: Vec<&ShortcutSpec> = SHORTCUT_SPECS
                    .iter()
                    .filter(|s| {
                        s.group == gname
                            && (needle.is_empty()
                                || s.title.to_ascii_lowercase().contains(&needle)
                                || s.group.to_ascii_lowercase().contains(&needle)
                                || s.keys
                                    .iter()
                                    .any(|k| k.to_ascii_lowercase().contains(&needle)))
                    })
                    .collect();

                if matching.is_empty() {
                    continue;
                }
                total_shown += matching.len();

                let grp = plain_pref_group(gname, None);
                for item in matching {
                    let row = plain_action_row(item.title, None);
                    let keys_box = gtk4::Box::builder()
                        .orientation(gtk4::Orientation::Horizontal)
                        .spacing(4)
                        .valign(gtk4::Align::Center)
                        .build();
                    for (idx, k) in item.keys.iter().enumerate() {
                        if idx > 0 {
                            keys_box.append(
                                &gtk4::Label::builder()
                                    .label("+")
                                    .css_classes(["dim-label", "caption"])
                                    .build(),
                            );
                        }
                        keys_box.append(
                            &gtk4::Label::builder()
                                .label(*k)
                                .css_classes(["jx-kbd"])
                                .build(),
                        );
                    }
                    row.add_suffix(&keys_box);
                    grp.add(&row);
                }
                container.append(&grp);
            }

            if total_shown == 0 {
                let none = gtk4::Label::builder()
                    .label("No keyboard shortcuts match your filter.")
                    .css_classes(["jx-editorial"])
                    .margin_top(24)
                    .margin_bottom(24)
                    .build();
                container.append(&none);
            }
        }
    };

    render_groups("");
    filter_entry.connect_search_changed(move |entry| {
        render_groups(&entry.text());
    });

    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(16)
        .margin_end(16)
        .build();
    let close_btn = gtk4::Button::builder().label("Close").build();
    footer.append(&close_btn);

    let (dialog, _) = present_jx_dialog(ctx, "Keyboard Shortcuts", 620, 500, &outer, Some(&footer));
    let dlg_w = dialog.downgrade();
    let closing = Cell::new(false);
    close_btn.connect_clicked(move |_| {
        if !closing.replace(true)
            && let Some(d) = dlg_w.upgrade()
        {
            d.close();
        }
    });
}

// ==================== About Boreal Dialog ====================

/// Present the standard `adw::AboutDialog` with Boreal's custom vector icon and live diagnostics.
pub fn open_about_dialog(ctx: &Rc<AppContext>) {
    let settings = ctx.ui_settings.borrow().clone();
    let stats_line = ctx
        .catalog
        .borrow()
        .as_ref()
        .and_then(|db| {
            let db_gen = db.generation().unwrap_or(0);
            db.catalog_stats().ok().map(|s| {
                format!(
                    "catalog_generation: g{db_gen}\napps_indexed: {}\npackages_indexed: {}\nbinaries_indexed: {}\nupdatable_apps: {}",
                    s.apps_count, s.packages_count, s.binaries_count, s.updatable_apps_count
                )
            })
        })
        .unwrap_or_else(|| "catalog_generation: unsynced".to_string());

    let raw_debug_info = format!(
        "boreal-gui {}\nrelease_channel: source\nboreal-cli {}\ngtk_version: {}.{}.{}\nadw_version: {}.{}.{}\ngpu_policy: {:?}\nview_mode: {:?}\ncolor_scheme: {:?}\nboreald_session_active: {}\nconfig_dir: {}\ncache_dir: {}\n{}",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_VERSION"),
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        ctx.gpu_decision,
        ctx.view_mode.get(),
        settings.color_scheme,
        ctx.daemon_active.get(),
        ctx.paths.config_dir.display(),
        ctx.paths.cache_dir.display(),
        stats_line,
    );
    // Diagnostic text is always sanitised by default before preview, copy or save.
    let debug_info = sanitize_diagnostics(&raw_debug_info);

    let about = adw::AboutDialog::builder()
        .application_name("Boreal")
        .application_icon("dev.boreal.Store")
        .developer_name("Jrixalo and Boreal Contributors")
        .version(env!("CARGO_PKG_VERSION"))
        .copyright(COPYRIGHT_NOTICE)
        .comments(
            "Software center and package manager for Fedora Linux unifying DNF5, Flatpak, AppImages, CLI toolchains, and Atomic workstation blueprints.",
        )
        .license_type(gtk4::License::Gpl30)
        .website("https://github.com/Jrixalo/boreal")
        .issue_url("https://github.com/Jrixalo/boreal/issues")
        .debug_info(&debug_info)
        .debug_info_filename("boreal-diagnostics.txt")
        .release_notes(
            "<p>Boreal 0.3.7:</p>\
             <ul>\
               <li>GitHub repository sources: add repositories by owner/repo or GitHub URL in Preferences → Sources or with boreal github add/list/remove/enable/disable</li>\
               <li>Fresh profiles include 130 bundled curated GitHub repositories across developer tools, media, AI, security, backup, system and productivity categories</li>\
               <li>GitHub source rows support category labels, enable/disable, open on GitHub with destination confirmation, and removal; changes persist in ~/.config/boreal/github-repos.json</li>\
               <li>No network request is made when adding, listing, toggling or removing GitHub sources</li>\
             </ul>",
        )
        .build();
    about.add_css_class("jx");
    about.add_link("Legal &amp; Privacy", "boreal://legal");
    about.add_link("Privacy Policy", "boreal://legal/privacy");
    about.add_link("Third-Party Licences", "boreal://legal/third_party");
    about.add_credit_section(
        Some("Design System"),
        &["Jrixalo Design System v2.0.1 (JX)"],
    );
    about.add_credit_section(
        Some("Architecture and Engineering"),
        &["Boreal Fedora Workstation & Atomic Contributors"],
    );
    {
        let ctx_c = Rc::clone(ctx);
        let about_w = about.downgrade();
        about.connect_activate_link(move |_, uri| {
            if let Some(rest) = uri.strip_prefix("boreal://legal") {
                if let Some(a) = about_w.upgrade() {
                    a.close();
                }
                let section = rest.trim_start_matches('/');
                let section = if section.is_empty() {
                    None
                } else {
                    Some(section)
                };
                open_legal_centre_dialog(&ctx_c, section);
                return true;
            }
            if uri.starts_with("https://") || uri.starts_with("http://") {
                confirm_open_external_url(&ctx_c, uri);
                return true;
            }
            false
        });
    }

    let parent = ctx.window_widget();
    about.present(parent.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiSettings;
    use boreal_core::BorealPaths;

    #[test]
    fn ui_settings_roundtrip_and_color_scheme_parsing() {
        let root =
            std::env::temp_dir().join(format!("boreal-ui-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = BorealPaths::from_root(&root);

        let initial = UiSettings::load_for_paths(&paths);
        assert_eq!(initial, UiSettings::default());

        let updated = UiSettings {
            color_scheme: UiColorScheme::Light,
            default_power_mode: true,
            show_status_bar: false,
            default_explore_tab: "categories".to_string(),
            auto_sync_on_start: true,
            search_include_libraries: true,
            welcome_acknowledged: true,
        };
        updated.save_for_paths(&paths).expect("save ui settings");

        let reloaded = UiSettings::load_for_paths(&paths);
        assert_eq!(reloaded, updated);
        assert_eq!(
            UiColorScheme::from_action_str(reloaded.color_scheme.as_action_str()),
            UiColorScheme::Light
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_profiles_are_treated_as_already_welcomed_but_new_profiles_are_not() {
        let root = std::env::temp_dir().join(format!(
            "boreal-ui-settings-legacy-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = BorealPaths::from_root(&root);

        // No config file at all: a fresh profile must see the welcome screen once.
        let fresh = UiSettings::load_for_paths(&paths);
        assert_eq!(fresh, UiSettings::default());
        assert!(!fresh.welcome_acknowledged);

        // Existing profile from an older release (JSON lacks welcome_acknowledged).
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.config_dir.join("ui-settings.json"),
            r#"{"color_scheme":"dark","default_power_mode":false,"show_status_bar":true,"default_explore_tab":"","auto_sync_on_start":false,"search_include_libraries":false}"#,
        )
        .unwrap();
        let legacy = UiSettings::load_for_paths(&paths);
        assert_eq!(legacy.color_scheme, UiColorScheme::Dark);
        assert!(
            legacy.welcome_acknowledged,
            "existing profiles must not be interrupted by the welcome screen after upgrade"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shortcut_catalog_covers_all_four_groups_with_nonempty_keys() {
        assert!(SHORTCUT_SPECS.len() >= 14);
        for group in [
            "Navigation",
            "Search & Filtering",
            "Packages & Recovery",
            "Interface & Window",
        ] {
            assert!(
                SHORTCUT_SPECS.iter().any(|s| s.group == group),
                "missing shortcut group {group}"
            );
        }
        for spec in SHORTCUT_SPECS {
            assert!(!spec.title.is_empty());
            assert!(!spec.keys.is_empty());
        }
    }
}
