// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete Desktop Application Shell for Boreal (Jrixalo Design System v2.0.1):
//! - Left `gtk4::ListBox` Navigation Rail with custom Boreal Aurora vector emblem, live `STD`/`DEV`
//!   mode badge, custom `boreal-*-symbolic` icons, and `TOOLS` section (`Sideload Package…`,
//!   `Software Sources`, `System Doctor`, `Fix-It Assistant`)
//! - Top `adw::HeaderBar` with Sidebar toggle (`F9`), linked `[ < | > ]` **Back & Forward**
//!   navigation history buttons (`Alt+←` / `Alt+→`), dynamic Context Breadcrumb chip, clamped
//!   16 ms debounced `SearchEntry` (`Ctrl+K`, `Esc`), Catalog Sync (`Ctrl+R`), Mode toggle
//!   (`Ctrl+Shift+D`), and **Primary Application Menu (`☰`, `F10`)** with inline Theme Switcher
//!   (`Auto` / `Light` / `Dark`) + standard actions (`Preferences`, `Shortcuts`, `About`, `Quit`)
//! - Multi-segment Desktop **Status & Telemetry Bar** (live LED dot, job progress, Pause/Cancel,
//!   collapsible Activity & Live Console drawer `Ctrl+Shift+Q`, live Catalog counts, active
//!   backends shortcut, and one-click Theme cycle)
//! - Full `gio::SimpleAction` integration & global `gtk4::ShortcutController`.

use crate::perf::LaunchTarget;
use crate::state::{ActivityUiHandles, AppContext, NavPage, UiColorScheme, ViewMode};
use crate::views::detail::open_app_detail;
use crate::views::dialogs::{open_about_dialog, open_preferences_dialog, open_shortcuts_dialog};
use crate::views::explore::{build_explore_page, build_search_results_page};
use crate::views::fixit::{
    FixItCallbacks, FixItScenario, open_fixit_dialog, open_fixit_hub_dialog,
};
use crate::views::installed::build_installed_page;
use crate::views::legal::{open_legal_centre_dialog, open_welcome_dialog};
use crate::views::power::{
    build_blueprints_page, build_cli_dev_page, build_history_recovery_page,
    open_sideload_inspector, prompt_sideload_file,
};
use crate::views::storage_doctor::build_storage_doctor_page;
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::updates::build_updates_page;
use crate::views::widgets::jx_section_overline;
use boreal_core::SearchFilters;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// Popped navigation destination remembered for the HeaderBar Forward (`>`) button (`Alt+→`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ForwardEntry {
    AppDetail(String),
    Search(String),
}

/// Sources shown in the status bar for the current host mode.
pub(crate) fn sources_status_label(is_fedora_host: bool, has_flatpak: bool) -> &'static str {
    match (is_fedora_host, has_flatpak) {
        (true, true) => "DNF5 · Flatpak",
        (true, false) => "DNF5",
        (false, true) => "Flatpak",
        (false, false) => "Sources",
    }
}

pub(crate) fn sources_rail_tooltip(is_fedora_host: bool) -> &'static str {
    if is_fedora_host {
        "Manage Flatpak remotes and Fedora DNF5 repositories (Ctrl+,)"
    } else {
        "Manage Flatpak remotes (Ctrl+,)"
    }
}

pub(crate) fn fixit_rail_tooltip(is_fedora_host: bool) -> &'static str {
    if is_fedora_host {
        "Open actionable Fedora Fix-It recovery workflows"
    } else {
        "Open actionable Fix-It recovery workflows"
    }
}

pub(crate) fn search_accessible_label(is_fedora_host: bool) -> &'static str {
    if is_fedora_host {
        "Search Fedora apps, Flatpaks, and CLI binaries"
    } else {
        "Search apps, Flatpaks, and CLI binaries"
    }
}

pub(crate) fn sources_status_tooltip(is_fedora_host: bool) -> &'static str {
    if is_fedora_host {
        "Inspect Flatpak Remotes & Fedora Repositories"
    } else {
        "Inspect Flatpak Remotes"
    }
}

pub(crate) fn sources_status_a11y(is_fedora_host: bool) -> &'static str {
    if is_fedora_host {
        "Open Flatpak remotes and Fedora repositories"
    } else {
        "Open Flatpak remotes"
    }
}

/// Build and wire the main `adw::ApplicationWindow` (ready for immediate Frame-1 presentation).
pub fn build_main_window(
    app: &adw::Application,
    ctx: &Rc<AppContext>,
    initial_target: LaunchTarget,
    smoke_audit_views: bool,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Boreal")
        .icon_name("dev.boreal.Store")
        .default_width(1280)
        .default_height(840)
        .width_request(360)
        .height_request(480)
        .build();
    window.add_css_class("jx");
    ctx.set_window(&window);
    let host_is_fedora = crate::views::fixit::current_fixit_host_mode(ctx).is_fedora_family();

    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(228.0)
        .max_sidebar_width(276.0)
        .sidebar_width_fraction(0.22)
        .show_content(true)
        .build();

    let narrow_mode = Rc::new(Cell::new(false));
    let user_collapsed = Rc::new(Cell::new(false));
    let initial_power = ctx.is_power_mode();

    // ==================== Left Navigation Rail ====================
    let sidebar_toolbar = adw::ToolbarView::new();
    let sidebar_hdr = adw::HeaderBar::builder()
        .show_end_title_buttons(split_view.is_collapsed())
        .build();
    {
        let hdr = sidebar_hdr.clone();
        split_view.connect_collapsed_notify(move |sv| {
            hdr.set_show_end_title_buttons(sv.is_collapsed());
        });
    }

    let brand_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();
    let brand_icon = gtk4::Image::builder()
        .icon_name("dev.boreal.Store")
        .pixel_size(24)
        .build();
    brand_box.append(&brand_icon);
    brand_box.append(
        &gtk4::Label::builder()
            .label("Boreal")
            .css_classes(["title-4"])
            .build(),
    );
    let brand_mode_pill = gtk4::Label::builder()
        .label("DEV")
        .visible(initial_power)
        .valign(gtk4::Align::Center)
        .css_classes(["boreal-pill", "pill-accent"])
        .build();
    brand_box.append(&brand_mode_pill);
    sidebar_hdr.set_title_widget(Some(&brand_box));
    sidebar_toolbar.add_top_bar(&sidebar_hdr);

    let sidebar_vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .vexpand(true)
        .build();

    let workspace_overline = jx_section_overline("WORKSPACE");
    workspace_overline.set_margin_top(12);
    workspace_overline.set_margin_start(16);
    workspace_overline.set_margin_end(16);
    sidebar_vbox.append(&workspace_overline);

    let nav_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .vexpand(true)
        .build();
    nav_list.set_accessible_role(gtk4::AccessibleRole::List);
    nav_list.update_property(&[gtk4::accessible::Property::Label("Primary Navigation")]);

    let mut nav_rows: HashMap<NavPage, gtk4::ListBoxRow> = HashMap::new();
    let updates_badge = gtk4::Label::builder()
        .label("0")
        .visible(false)
        .valign(gtk4::Align::Center)
        .css_classes(["boreal-nav-badge"])
        .build();
    *ctx.updates_badge.borrow_mut() = Some(updates_badge.clone());

    for page in NavPage::ALL {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();
        row_box.append(&gtk4::Image::from_icon_name(page.icon_name()));
        let lbl = gtk4::Label::builder()
            .label(page.title())
            .xalign(0.0)
            .hexpand(true)
            .build();
        row_box.append(&lbl);

        if page == NavPage::Updates {
            row_box.append(&updates_badge);
        } else if page.is_power_only() {
            let p_tag = gtk4::Label::builder()
                .label("DEV")
                .css_classes(["caption", "dim-label", "jx-mono"])
                .valign(gtk4::Align::Center)
                .build();
            row_box.append(&p_tag);
        }

        let row = gtk4::ListBoxRow::builder()
            .child(&row_box)
            .visible(!page.is_power_only() || initial_power)
            .build();
        row.set_accessible_role(gtk4::AccessibleRole::ListItem);
        row.update_property(&[gtk4::accessible::Property::Label(page.title())]);
        nav_list.append(&row);
        nav_rows.insert(page, row);
    }

    let nav_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&nav_list)
        .build();
    sidebar_vbox.append(&nav_scroll);

    // Quick Tools Footer in Left Rail
    sidebar_vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let quick_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .margin_top(8)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    let tools_overline = jx_section_overline("TOOLS");
    tools_overline.set_margin_start(8);
    tools_overline.set_margin_bottom(4);
    quick_box.append(&tools_overline);

    let sideload_btn = build_rail_tool_button(
        "boreal-sideload-symbolic",
        "Sideload Package…",
        "Inspect and sideload a local RPM, AppImage, or Flatpak file (Ctrl+O)",
    );
    {
        let ctx_s = Rc::clone(ctx);
        sideload_btn.connect_clicked(move |_| prompt_sideload_file(&ctx_s));
    }
    quick_box.append(&sideload_btn);

    let sources_btn = build_rail_tool_button(
        "boreal-repo-symbolic",
        "Software Sources",
        sources_rail_tooltip(host_is_fedora),
    );
    {
        let ctx_src = Rc::clone(ctx);
        sources_btn.connect_clicked(move |_| open_preferences_dialog(&ctx_src, Some("sources")));
    }
    quick_box.append(&sources_btn);

    let doctor_btn = build_rail_tool_button(
        "boreal-doctor-symbolic",
        "System Doctor",
        "Open System Doctor diagnostics, storage health, and store coexistence",
    );
    quick_box.append(&doctor_btn);

    let fixit_btn = build_rail_tool_button(
        "boreal-fixit-symbolic",
        "Fix-It Assistant",
        fixit_rail_tooltip(host_is_fedora),
    );
    {
        let ctx_f = Rc::clone(ctx);
        fixit_btn.connect_clicked(move |_| open_fixit_hub_dialog(&ctx_f));
    }
    quick_box.append(&fixit_btn);
    sidebar_vbox.append(&quick_box);

    sidebar_toolbar.set_content(Some(&sidebar_vbox));

    let sidebar_nav_page = adw::NavigationPage::builder()
        .title("Navigation")
        .tag("sidebar")
        .child(&sidebar_toolbar)
        .build();
    split_view.set_sidebar(Some(&sidebar_nav_page));

    // ==================== Right Content HeaderBar & Chrome ====================
    let content_toolbar = adw::ToolbarView::new();
    let header_bar = adw::HeaderBar::new();

    // Sidebar Toggle Button (F9)
    let sidebar_toggle_btn = gtk4::Button::builder()
        .icon_name("boreal-sidebar-symbolic")
        .tooltip_text("Toggle Navigation Sidebar (F9)")
        .build();
    sidebar_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle navigation sidebar",
    )]);
    header_bar.pack_start(&sidebar_toggle_btn);

    // Linked [ < | > ] Back & Forward Navigation Cluster (Alt+← / Alt+→)
    let nav_history_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(0)
        .css_classes(["linked"])
        .build();

    let back_btn = gtk4::Button::builder()
        .icon_name("boreal-back-symbolic")
        .tooltip_text("Back (Alt+←)")
        .sensitive(false)
        .build();
    back_btn.update_property(&[gtk4::accessible::Property::Label("Navigate back")]);

    let forward_btn = gtk4::Button::builder()
        .icon_name("boreal-forward-symbolic")
        .tooltip_text("Forward (Alt+→)")
        .sensitive(false)
        .build();
    forward_btn.update_property(&[gtk4::accessible::Property::Label("Navigate forward")]);

    nav_history_box.append(&back_btn);
    nav_history_box.append(&forward_btn);
    header_bar.pack_start(&nav_history_box);

    // Dynamic Context Breadcrumb chip (shows sub-page context when stack depth > 1 on wide windows)
    let breadcrumb_lbl = gtk4::Label::builder()
        .label("")
        .visible(false)
        .valign(gtk4::Align::Center)
        .css_classes(["jx-breadcrumb"])
        .build();
    header_bar.pack_start(&breadcrumb_lbl);

    // Clamped Live SearchEntry (Ctrl+K, 16 ms debounce + generation-guarded background search)
    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Search apps, packages, binaries…")
        .hexpand(true)
        .width_chars(28)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(search_accessible_label(
        host_is_fedora,
    ))]);
    let search_clamp = adw::Clamp::builder()
        .maximum_size(520)
        .tightening_threshold(320)
        .child(&search_entry)
        .build();
    header_bar.set_title_widget(Some(&search_clamp));

    // Primary Application Hamburger Menu (☰, F10) — packed first at end so it sits rightmost!
    let (primary_menu_btn, sync_theme_buttons) = build_primary_menu_button(ctx);
    header_bar.pack_end(&primary_menu_btn);

    // Standard <-> Power/Developer Mode Toggle (Ctrl+Shift+D)
    let mode_btn_content = adw::ButtonContent::builder()
        .icon_name("boreal-terminal-symbolic")
        .label(if initial_power { "Power" } else { "Standard" })
        .build();
    let mode_toggle_btn = gtk4::ToggleButton::builder()
        .active(initial_power)
        .child(&mode_btn_content)
        .tooltip_text("Switch between Standard Mode and Power & Developer Mode (Ctrl+Shift+D)")
        .build();
    mode_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle Power and Developer Mode",
    )]);
    header_bar.pack_end(&mode_toggle_btn);

    // Refresh / Sync Catalog Button (Ctrl+R)
    let sync_btn = gtk4::Button::builder()
        .icon_name("boreal-sync-symbolic")
        .tooltip_text("Sync Software Catalog (Ctrl+R)")
        .build();
    sync_btn.update_property(&[gtk4::accessible::Property::Label(
        "Refresh and sync software catalog",
    )]);
    {
        let ctx_r = Rc::clone(ctx);
        sync_btn.connect_clicked(move |_| ctx_r.trigger_catalog_sync());
    }
    header_bar.pack_end(&sync_btn);

    content_toolbar.add_top_bar(&header_bar);

    // ==================== Desktop Status & Telemetry Bar + Activity Drawer ====================
    let (status_container, activity_toggle_btn, status_telemetry_strip, activity_handles) =
        build_status_bar_and_drawer(ctx);
    *ctx.activity_ui.borrow_mut() = Some(activity_handles);
    ctx.sync_activity_ui();

    // Adaptive breakpoint (< 780sp): collapse sidebar AND hide secondary right-hand status pills
    // so narrow 360px windows stay clean and unclipped.
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        780.0,
        adw::LengthUnit::Sp,
    ));
    {
        let sv = split_view.clone();
        let narrow = Rc::clone(&narrow_mode);
        let strip = status_telemetry_strip.clone();
        let crumb = breadcrumb_lbl.clone();
        bp.connect_apply(move |_| {
            narrow.set(true);
            sv.set_collapsed(true);
            sv.set_show_content(true);
            strip.set_visible(false);
            crumb.set_visible(false);
        });
    }
    {
        let sv = split_view.clone();
        let narrow = Rc::clone(&narrow_mode);
        let u_col = Rc::clone(&user_collapsed);
        let strip = status_telemetry_strip.clone();
        let crumb = breadcrumb_lbl.clone();
        let nav_c = ctx.nav_view.clone();
        bp.connect_unapply(move |_| {
            narrow.set(false);
            sv.set_collapsed(u_col.get());
            sv.set_show_content(true);
            strip.set_visible(true);
            crumb.set_visible(nav_c.navigation_stack().n_items() > 1);
        });
    }
    window.add_breakpoint(bp);

    // Center Stack: NavigationView + persistent Desktop Status Bar inside ToastOverlay
    let main_vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .vexpand(true)
        .build();
    ctx.nav_view.set_vexpand(true);
    main_vbox.append(&ctx.nav_view);
    main_vbox.append(&status_container);
    ctx.toast_overlay.set_child(Some(&main_vbox));

    content_toolbar.set_content(Some(&ctx.toast_overlay));
    let content_nav_page = adw::NavigationPage::builder()
        .title("Boreal")
        .tag("content")
        .child(&content_toolbar)
        .build();
    split_view.set_content(Some(&content_nav_page));
    window.set_content(Some(&split_view));

    // ==================== Back / Forward History & Breadcrumb Tracking ====================
    let forward_stack: Rc<RefCell<Vec<ForwardEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let navigating_forward = Rc::new(Cell::new(false));
    let last_stack_depth = Rc::new(Cell::new(1u32));

    let sync_history_buttons: Rc<dyn Fn()> = {
        let nav = ctx.nav_view.clone();
        let back_c = back_btn.clone();
        let fwd_c = forward_btn.clone();
        let fwd_stack = Rc::clone(&forward_stack);
        let crumb = breadcrumb_lbl.clone();
        let narrow = Rc::clone(&narrow_mode);
        let win_w = window.downgrade();

        Rc::new(move || {
            let depth = nav.navigation_stack().n_items();
            back_c.set_sensitive(depth > 1);
            fwd_c.set_sensitive(!fwd_stack.borrow().is_empty());

            let wide_enough_for_crumb =
                !narrow.get() && win_w.upgrade().is_some_and(|w| w.width() >= 1280);
            if depth > 1 && wide_enough_for_crumb {
                if let Some(vis) = nav.visible_page() {
                    crumb.set_label(&vis.title());
                    crate::views::widgets::apply_safe_ellipsize(&crumb, 18);
                    crumb.set_visible(true);
                }
            } else {
                crumb.set_visible(false);
            }
        })
    };

    {
        let nav_stack = ctx.nav_view.navigation_stack();
        let sync_h = Rc::clone(&sync_history_buttons);
        let fwd_s = Rc::clone(&forward_stack);
        let nav_fwd_flag = Rc::clone(&navigating_forward);
        let last_depth = Rc::clone(&last_stack_depth);

        nav_stack.connect_items_changed(move |model, _, _, _| {
            let new_depth = model.n_items();
            let prev_depth = last_depth.replace(new_depth);
            // Pushing a brand-new page organically invalidates stale forward entries.
            if new_depth > prev_depth && !nav_fwd_flag.get() {
                fwd_s.borrow_mut().clear();
            }
            sync_h();
        });
    }

    // Keep HeaderBar breadcrumb synchronized when async loaders update the visible page's title.
    {
        type TitleSignalWatch =
            Rc<RefCell<Option<(glib::WeakRef<adw::NavigationPage>, glib::SignalHandlerId)>>>;
        let title_watch: TitleSignalWatch = Rc::new(RefCell::new(None));
        let sync_vis = Rc::clone(&sync_history_buttons);
        ctx.nav_view.connect_visible_page_notify(move |nav| {
            if let Some((old_weak, old_id)) = title_watch.borrow_mut().take()
                && let Some(old_page) = old_weak.upgrade()
            {
                old_page.disconnect(old_id);
            }
            if let Some(vis) = nav.visible_page() {
                let sync_t = Rc::clone(&sync_vis);
                let sig_id = vis.connect_title_notify(move |_| sync_t());
                let weak = vis.downgrade();
                *title_watch.borrow_mut() = Some((weak, sig_id));
            }
            sync_vis();
        });
    }

    let go_back: Rc<dyn Fn()> = {
        let nav = ctx.nav_view.clone();
        let fwd_s = Rc::clone(&forward_stack);
        let search_e = search_entry.clone();
        let sync_h = Rc::clone(&sync_history_buttons);

        Rc::new(move || {
            if nav.navigation_stack().n_items() <= 1 {
                return;
            }
            if let Some(vis) = nav.visible_page()
                && let Some(tag) = vis.tag()
            {
                if let Some(app_id) = tag.strip_prefix("detail:") {
                    fwd_s
                        .borrow_mut()
                        .push(ForwardEntry::AppDetail(app_id.to_string()));
                } else if tag == "search" {
                    let q = search_e.text().trim().to_string();
                    if !q.is_empty() {
                        fwd_s.borrow_mut().push(ForwardEntry::Search(q));
                    }
                }
            }
            nav.pop();
            sync_h();
        })
    };

    let go_forward: Rc<dyn Fn()> = {
        let ctx_f = Rc::clone(ctx);
        let fwd_s = Rc::clone(&forward_stack);
        let nav_fwd_flag = Rc::clone(&navigating_forward);
        let search_e = search_entry.clone();
        let sync_h = Rc::clone(&sync_history_buttons);

        Rc::new(move || {
            let Some(entry) = fwd_s.borrow_mut().pop() else {
                return;
            };
            nav_fwd_flag.set(true);
            match entry {
                ForwardEntry::AppDetail(app_id) => {
                    open_app_detail(&ctx_f, &app_id);
                }
                ForwardEntry::Search(query) => {
                    search_e.set_text(&query);
                }
            }
            nav_fwd_flag.set(false);
            sync_h();
        })
    };

    {
        let gb = Rc::clone(&go_back);
        back_btn.connect_clicked(move |_| gb());
    }
    {
        let gf = Rc::clone(&go_forward);
        forward_btn.connect_clicked(move |_| gf());
    }

    // ==================== Navigation & Root Page Switching ====================
    let current_nav = Rc::new(Cell::new(NavPage::Explore));
    let nav_rows = Rc::new(nav_rows);
    let suppress_search = Rc::new(Cell::new(false));
    let suppress_mode_toggle = Rc::new(Cell::new(false));
    let pending_search_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let clear_search_silent: Rc<dyn Fn()> = {
        let ctx_cs = Rc::clone(ctx);
        let search_cs = search_entry.clone();
        let suppress_cs = Rc::clone(&suppress_search);
        let timer_cs = Rc::clone(&pending_search_timer);
        Rc::new(move || {
            if let Some(old_timer) = timer_cs.borrow_mut().take() {
                old_timer.remove();
            }
            ctx_cs.search_debounce.bump("");
            if !search_cs.text().is_empty() {
                suppress_cs.set(true);
                search_cs.set_text("");
                suppress_cs.set(false);
            }
        })
    };

    let ensure_power_mode: Rc<dyn Fn()> = {
        let ctx_ep = Rc::clone(ctx);
        let nav_rows_ep = Rc::clone(&nav_rows);
        let mode_btn_ep = mode_toggle_btn.clone();
        let mode_content_ep = mode_btn_content.clone();
        let brand_pill_ep = brand_mode_pill.clone();
        let suppress_ep = Rc::clone(&suppress_mode_toggle);
        Rc::new(move || {
            if ctx_ep.view_mode.get().is_power() && mode_btn_ep.is_active() {
                return;
            }
            ctx_ep.view_mode.set(ViewMode::Power);
            mode_content_ep.set_label(ViewMode::Power.label());
            brand_pill_ep.set_visible(true);
            for (&page, row) in nav_rows_ep.iter() {
                if page.is_power_only() {
                    row.set_visible(true);
                }
            }
            suppress_ep.set(true);
            mode_btn_ep.set_active(true);
            suppress_ep.set(false);
        })
    };

    let navigate_to: Rc<dyn Fn(NavPage)> = {
        let ctx = Rc::clone(ctx);
        let current_nav = Rc::clone(&current_nav);
        let nav_rows = Rc::clone(&nav_rows);
        let nav_list = nav_list.clone();
        let split_view = split_view.clone();
        let clear_search = Rc::clone(&clear_search_silent);
        let ensure_power = Rc::clone(&ensure_power_mode);
        let fwd_s = Rc::clone(&forward_stack);
        let sync_h = Rc::clone(&sync_history_buttons);

        Rc::new(move |page: NavPage| {
            if page.is_power_only() && !ctx.is_power_mode() {
                ensure_power();
            }
            clear_search();
            fwd_s.borrow_mut().clear();
            current_nav.set(page);
            if let Some(row) = nav_rows.get(&page)
                && nav_list.selected_row().as_ref() != Some(row)
            {
                nav_list.select_row(Some(row));
            }
            let nav_page = build_root_nav_page(&ctx, page);
            ctx.nav_view.replace(&[nav_page]);
            if split_view.is_collapsed() {
                split_view.set_show_content(true);
            }
            sync_h();
        })
    };
    ctx.set_nav_page_handler(Rc::clone(&navigate_to));

    // Mount Frame-0 Explore immediately (off-screen pages remain strictly lazy!).
    {
        if let Some(row) = nav_rows.get(&NavPage::Explore) {
            nav_list.select_row(Some(row));
        }
        let explore_page = build_root_nav_page(ctx, NavPage::Explore);
        ctx.nav_view.replace(&[explore_page]);
        sync_history_buttons();
    }

    // Wire sidebar list selection + clicking active row pops cleanly back to root
    {
        let nav_rows_c = Rc::clone(&nav_rows);
        let navigate_c = Rc::clone(&navigate_to);
        let current_c = Rc::clone(&current_nav);
        nav_list.connect_row_selected(move |_, row_opt| {
            let Some(row) = row_opt else {
                return;
            };
            for (&page, candidate) in nav_rows_c.iter() {
                if candidate == row && current_c.get() != page {
                    navigate_c(page);
                    break;
                }
            }
        });
    }
    {
        let ctx_act = Rc::clone(ctx);
        let nav_rows_a = Rc::clone(&nav_rows);
        let navigate_a = Rc::clone(&navigate_to);
        let current_a = Rc::clone(&current_nav);
        let clear_search_a = Rc::clone(&clear_search_silent);
        let split_a = split_view.clone();
        nav_list.connect_row_activated(move |_, row| {
            for (&page, candidate) in nav_rows_a.iter() {
                if candidate == row {
                    if current_a.get() != page {
                        navigate_a(page);
                    } else {
                        clear_search_a();
                        let root_tag = page.as_id();
                        let already_at_root = ctx_act.nav_view.navigation_stack().n_items() <= 1
                            && ctx_act
                                .nav_view
                                .visible_page()
                                .and_then(|p| p.tag())
                                .is_some_and(|t| t == root_tag);
                        if !already_at_root && !ctx_act.nav_view.pop_to_tag(root_tag) {
                            navigate_a(page);
                        }
                        if split_a.is_collapsed() {
                            split_a.set_show_content(true);
                        }
                    }
                    break;
                }
            }
        });
    }

    // Wire Quick Action: System Doctor -> Storage & Health
    {
        let navigate_c = Rc::clone(&navigate_to);
        doctor_btn.connect_clicked(move |_| navigate_c(NavPage::StorageHealth));
    }

    // Wire Sidebar Toggle (F9)
    let toggle_sidebar: Rc<dyn Fn()> = {
        let sv = split_view.clone();
        let win_w = window.downgrade();
        let narrow = Rc::clone(&narrow_mode);
        let u_col = Rc::clone(&user_collapsed);
        Rc::new(move || {
            let is_narrow = narrow.get() || win_w.upgrade().is_some_and(|w| w.width() < 780);
            if is_narrow {
                if !sv.is_collapsed() {
                    sv.set_collapsed(true);
                }
                sv.set_show_content(!sv.shows_content());
            } else {
                let next_collapsed = !sv.is_collapsed();
                u_col.set(next_collapsed);
                sv.set_collapsed(next_collapsed);
                sv.set_show_content(true);
            }
        })
    };
    {
        let ts = Rc::clone(&toggle_sidebar);
        sidebar_toggle_btn.connect_clicked(move |_| ts());
    }

    // Wire Standard <-> Power/Developer Mode Toggle (Ctrl+Shift+D)
    {
        let ctx_m = Rc::clone(ctx);
        let nav_rows_m = Rc::clone(&nav_rows);
        let nav_list_m = nav_list.clone();
        let navigate_m = Rc::clone(&navigate_to);
        let current_m = Rc::clone(&current_nav);
        let suppress_m = Rc::clone(&suppress_mode_toggle);
        let mode_content_m = mode_btn_content.clone();
        let brand_pill_m = brand_mode_pill.clone();
        let win_weak_m = window.downgrade();

        mode_toggle_btn.connect_toggled(move |btn| {
            if suppress_m.get() {
                return;
            }
            let cur = ctx_m.view_mode.get();
            let next_mode = if btn.is_active() != cur.is_power() {
                cur.toggle()
            } else {
                cur
            };
            ctx_m.view_mode.set(next_mode);
            mode_content_m.set_label(next_mode.label());

            brand_pill_m.set_visible(next_mode.is_power());

            if let Some(win) = win_weak_m.upgrade()
                && let Some(act) = win.lookup_action("power-mode")
                && let Ok(sa) = act.downcast::<gio::SimpleAction>()
            {
                sa.set_state(&next_mode.is_power().to_variant());
            }

            for (&page, row) in nav_rows_m.iter() {
                if page.is_power_only() {
                    row.set_visible(next_mode.is_power());
                }
            }

            let stack = ctx_m.nav_view.navigation_stack();
            let depth = stack.n_items();
            let target_root = if !next_mode.is_power() && current_m.get().is_power_only() {
                NavPage::Explore
            } else {
                current_m.get()
            };

            if depth <= 1 {
                navigate_m(target_root);
            } else {
                current_m.set(target_root);
                if let Some(row) = nav_rows_m.get(&target_root)
                    && nav_list_m.selected_row().as_ref() != Some(row)
                {
                    nav_list_m.select_row(Some(row));
                }
                let mut rebuilt_stack: Vec<adw::NavigationPage> =
                    Vec::with_capacity(depth as usize);
                rebuilt_stack.push(build_root_nav_page(&ctx_m, target_root));
                for idx in 1..depth {
                    if let Some(obj) = stack.item(idx)
                        && let Ok(pushed_page) = obj.downcast::<adw::NavigationPage>()
                    {
                        rebuilt_stack.push(pushed_page);
                    }
                }
                ctx_m.nav_view.replace(&rebuilt_stack);
            }
            if std::env::var_os("BOREAL_AUDIT_SCREENSHOT_DIR").is_none() {
                ctx_m.toast(&format!("Switched to {} Mode", next_mode.label()));
            }
        });
    }

    // ==================== Live 16 ms Debounced Generation-Guarded Search ====================
    {
        let ctx_s = Rc::clone(ctx);
        let pending_timer = Rc::clone(&pending_search_timer);
        let suppress_c = Rc::clone(&suppress_search);
        let sync_h = Rc::clone(&sync_history_buttons);

        search_entry.connect_search_changed(move |entry| {
            if suppress_c.get() {
                return;
            }
            let raw = entry.text().to_string();
            let trimmed = raw.trim().to_string();
            let gen_id = ctx_s.search_debounce.bump(&trimmed);

            if let Some(old_timer) = pending_timer.borrow_mut().take() {
                old_timer.remove();
            }

            if trimmed.is_empty() {
                if ctx_s
                    .nav_view
                    .visible_page()
                    .and_then(|p| p.tag())
                    .is_some_and(|t| t == "search")
                {
                    ctx_s.nav_view.pop();
                }
                return;
            }

            let ctx_fire = Rc::clone(&ctx_s);
            let timer_slot = Rc::clone(&pending_timer);
            let sync_done = Rc::clone(&sync_h);
            let delay = Duration::from_millis(ctx_s.search_debounce.debounce_ms());
            let source_id = glib::timeout_add_local_once(delay, move || {
                *timer_slot.borrow_mut() = None;
                if !ctx_fire.search_debounce.is_current(gen_id) {
                    return;
                }
                let q = trimmed.clone();
                let rx = ctx_fire.search_client().query(
                    gen_id,
                    q.clone(),
                    SearchFilters {
                        limit: 50,
                        include_libraries: ctx_fire.ui_settings.borrow().search_include_libraries,
                        ..SearchFilters::default()
                    },
                );
                let ctx_res = Rc::clone(&ctx_fire);
                glib::MainContext::default().spawn_local(async move {
                    let Ok((resp_gen, res)) = rx.await else {
                        return;
                    };
                    if !ctx_res.search_debounce.is_current(resp_gen) {
                        return;
                    }
                    let results_widget = build_search_results_page(
                        &ctx_res,
                        &q,
                        res.as_deref().map_err(String::as_str),
                    );
                    if let Some(existing) = ctx_res.nav_view.find_page("search") {
                        existing.set_title(&format!("Search: {q}"));
                        existing.set_child(Some(&results_widget));
                        let search_is_visible = ctx_res
                            .nav_view
                            .visible_page()
                            .and_then(|p| p.tag())
                            .is_some_and(|t| t == "search");
                        if !search_is_visible {
                            ctx_res.nav_view.pop_to_tag("search");
                        }
                    } else {
                        let page = adw::NavigationPage::builder()
                            .title(format!("Search: {q}"))
                            .tag("search")
                            .child(&results_widget)
                            .build();
                        ctx_res.nav_view.push(&page);
                    }
                    sync_done();
                });
            });
            *pending_timer.borrow_mut() = Some(source_id);
        });
    }

    // Pressing Esc in SearchEntry clears the query and returns keyboard focus to content.
    {
        let nav_esc = ctx.nav_view.clone();
        search_entry.connect_stop_search(move |entry| {
            if !entry.text().is_empty() {
                entry.set_text("");
            }
            if !nav_esc.child_focus(gtk4::DirectionType::TabForward) {
                nav_esc.grab_focus();
            }
        });
    }

    // ==================== Standard Gio Actions & Global Keyboard Shortcuts ====================
    install_window_actions(
        app,
        &window,
        ctx,
        &mode_toggle_btn,
        &activity_toggle_btn,
        &toggle_sidebar,
        &go_back,
        &go_forward,
        &sync_theme_buttons,
    );

    install_global_shortcuts(
        &window,
        ctx,
        &search_entry,
        &mode_toggle_btn,
        &activity_toggle_btn,
        &toggle_sidebar,
        &go_back,
        &go_forward,
        &ensure_power_mode,
        &navigate_to,
    );

    // ==================== Live Single-Instance & Startup Deep-Link Routing ====================
    let route_target: Rc<dyn Fn(LaunchTarget)> = {
        let ctx_rt = Rc::clone(ctx);
        let search_rt = search_entry.clone();
        let suppress_rt = Rc::clone(&suppress_search);
        let ensure_power_rt = Rc::clone(&ensure_power_mode);
        let navigate_rt = Rc::clone(&navigate_to);
        let split_rt = split_view.clone();

        Rc::new(move |target: LaunchTarget| match target {
            LaunchTarget::None => {}
            LaunchTarget::AppDetail(app_id) => {
                if split_rt.is_collapsed() {
                    split_rt.set_show_content(true);
                }
                let detail_tag = format!("detail:{app_id}");
                if ctx_rt.nav_view.find_page(&detail_tag).is_some() {
                    ctx_rt.nav_view.pop_to_tag(&detail_tag);
                } else {
                    open_app_detail(&ctx_rt, &app_id);
                }
            }
            LaunchTarget::Search(query) => {
                if split_rt.is_collapsed() {
                    split_rt.set_show_content(true);
                }
                if search_rt.text().as_str() == query {
                    if ctx_rt.nav_view.find_page("search").is_some() {
                        ctx_rt.nav_view.pop_to_tag("search");
                    } else {
                        suppress_rt.set(true);
                        search_rt.set_text("");
                        suppress_rt.set(false);
                        search_rt.set_text(&query);
                    }
                } else {
                    search_rt.set_text(&query);
                }
            }
            LaunchTarget::Blueprint(path) => {
                *ctx_rt.pending_blueprint_path.borrow_mut() = Some(path);
                ensure_power_rt();
                navigate_rt(NavPage::Blueprints);
            }
            LaunchTarget::Sideload(path, kind) => {
                if split_rt.is_collapsed() {
                    split_rt.set_show_content(true);
                }
                open_sideload_inspector(&ctx_rt, path, kind);
            }
            LaunchTarget::Updates => {
                if split_rt.is_collapsed() {
                    split_rt.set_show_content(true);
                }
                navigate_rt(NavPage::Updates);
            }
            LaunchTarget::Installed => {
                if split_rt.is_collapsed() {
                    split_rt.set_show_content(true);
                }
                navigate_rt(NavPage::Installed);
            }
        })
    };
    ctx.set_route_handler(Rc::clone(&route_target));
    route_target(initial_target);

    if smoke_audit_views {
        schedule_smoke_audit_walkthrough(
            &window,
            ctx,
            &navigate_to,
            &mode_toggle_btn,
            &activity_toggle_btn,
            &search_entry,
        );
    }

    window
}

fn build_rail_tool_button(icon_name: &str, label: &str, a11y: &str) -> gtk4::Button {
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    inner.append(&gtk4::Image::from_icon_name(icon_name));
    inner.append(&gtk4::Label::builder().label(label).xalign(0.0).build());

    let btn = gtk4::Button::builder()
        .child(&inner)
        .tooltip_text(a11y)
        .css_classes(["flat"])
        .build();
    btn.update_property(&[gtk4::accessible::Property::Label(a11y)]);
    btn
}

/// Build the primary Hamburger Application Menu (`☰`, `F10`) featuring an inline Theme Switcher
/// (`System` / `Light` / `Dark`) widget at the top and standard desktop actions below.
fn build_primary_menu_button(
    ctx: &Rc<AppContext>,
) -> (gtk4::MenuButton, Rc<dyn Fn(UiColorScheme)>) {
    let menu_root = gio::Menu::new();

    // Custom top section hosting our inline Theme Switcher child widget (`custom = "theme"`).
    let sec_theme = gio::Menu::new();
    let theme_item = gio::MenuItem::new(None, None);
    theme_item.set_attribute_value("custom", Some(&"theme".to_variant()));
    sec_theme.append_item(&theme_item);
    menu_root.append_section(None, &sec_theme);

    let sec_ops = gio::Menu::new();
    sec_ops.append(Some("Sideload Package File…"), Some("win.sideload"));
    sec_ops.append(Some("Sync Software Catalog"), Some("win.sync-catalog"));
    sec_ops.append(Some("Software Sources…"), Some("win.sources"));
    sec_ops.append(Some("Fix-It Recovery Assistant…"), Some("win.fixit-hub"));
    menu_root.append_section(None, &sec_ops);

    let sec_view = gio::Menu::new();
    sec_view.append(Some("Power & Developer Mode"), Some("win.power-mode"));
    sec_view.append(Some("Activity & Live Console"), Some("win.activity-drawer"));
    menu_root.append_section(None, &sec_view);

    let sec_app = gio::Menu::new();
    sec_app.append(Some("Preferences"), Some("win.preferences"));
    sec_app.append(Some("Legal & Privacy"), Some("win.legal"));
    sec_app.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    sec_app.append(Some("About Boreal"), Some("win.about"));
    sec_app.append(Some("Quit"), Some("app.quit"));
    menu_root.append_section(None, &sec_app);

    let popover = gtk4::PopoverMenu::from_model(Some(&menu_root));
    popover.add_css_class("jx");

    // Inline Theme Switcher row: [ Auto | Light | Dark ]
    let switcher_outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(4)
        .margin_start(8)
        .margin_end(8)
        .build();
    let switcher_lbl = jx_section_overline("APPEARANCE");
    switcher_outer.append(&switcher_lbl);

    let seg_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .homogeneous(true)
        .css_classes(["jx-theme-switcher"])
        .build();

    let cur_scheme = ctx.ui_settings.borrow().color_scheme;
    let btn_sys = make_inline_theme_btn(
        "boreal-theme-auto-symbolic",
        "Auto",
        "Follow desktop appearance",
        cur_scheme == UiColorScheme::System,
    );
    let btn_light = make_inline_theme_btn(
        "boreal-sun-symbolic",
        "Light",
        "JX Light theme (Warm Paper)",
        cur_scheme == UiColorScheme::Light,
    );
    let btn_dark = make_inline_theme_btn(
        "boreal-moon-symbolic",
        "Dark",
        "JX Dark theme (Coral & Cream)",
        cur_scheme == UiColorScheme::Dark,
    );
    btn_light.set_group(Some(&btn_sys));
    btn_dark.set_group(Some(&btn_sys));

    seg_box.append(&btn_sys);
    seg_box.append(&btn_light);
    seg_box.append(&btn_dark);
    switcher_outer.append(&seg_box);
    popover.add_child(&switcher_outer, "theme");

    let suppress_theme_btn = Rc::new(Cell::new(false));
    for (btn, scheme) in [
        (&btn_sys, UiColorScheme::System),
        (&btn_light, UiColorScheme::Light),
        (&btn_dark, UiColorScheme::Dark),
    ] {
        let ctx_c = Rc::clone(ctx);
        let sup = Rc::clone(&suppress_theme_btn);
        btn.connect_toggled(move |b| {
            if !sup.get() && b.is_active() {
                ctx_c.set_color_scheme(scheme);
            }
        });
    }

    let sync_theme_buttons: Rc<dyn Fn(UiColorScheme)> = {
        let b_sys = btn_sys.downgrade();
        let b_light = btn_light.downgrade();
        let b_dark = btn_dark.downgrade();
        let sup = Rc::clone(&suppress_theme_btn);
        Rc::new(move |scheme| {
            sup.set(true);
            match scheme {
                UiColorScheme::System => {
                    if let Some(b) = b_sys.upgrade() {
                        b.set_active(true);
                    }
                }
                UiColorScheme::Light => {
                    if let Some(b) = b_light.upgrade() {
                        b.set_active(true);
                    }
                }
                UiColorScheme::Dark => {
                    if let Some(b) = b_dark.upgrade() {
                        b.set_active(true);
                    }
                }
            }
            sup.set(false);
        })
    };

    let menu_btn = gtk4::MenuButton::builder()
        .icon_name("boreal-menu-symbolic")
        .popover(&popover)
        .primary(true)
        .tooltip_text("Main Application Menu (F10)")
        .build();
    menu_btn.update_property(&[gtk4::accessible::Property::Label("Main application menu")]);

    (menu_btn, sync_theme_buttons)
}

fn make_inline_theme_btn(
    icon_name: &str,
    label: &str,
    tooltip: &str,
    active: bool,
) -> gtk4::ToggleButton {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .halign(gtk4::Align::Center)
        .build();
    row.append(&gtk4::Image::from_icon_name(icon_name));
    row.append(&gtk4::Label::new(Some(label)));

    let btn = gtk4::ToggleButton::builder()
        .child(&row)
        .active(active)
        .tooltip_text(tooltip)
        .css_classes(["jx-theme-btn"])
        .build();
    btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    btn
}

#[allow(clippy::too_many_arguments)]
fn install_window_actions(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    ctx: &Rc<AppContext>,
    mode_toggle_btn: &gtk4::ToggleButton,
    activity_toggle_btn: &gtk4::ToggleButton,
    toggle_sidebar: &Rc<dyn Fn()>,
    go_back: &Rc<dyn Fn()>,
    go_forward: &Rc<dyn Fn()>,
    sync_theme_buttons: &Rc<dyn Fn(UiColorScheme)>,
) {
    // app.quit (Ctrl+Q)
    if app.lookup_action("quit").is_none() {
        let quit_action = gio::SimpleAction::new("quit", None);
        let win_w = window.downgrade();
        quit_action.connect_activate(move |_, _| {
            if let Some(w) = win_w.upgrade() {
                w.close();
            }
        });
        app.add_action(&quit_action);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
    }

    // win.sideload (Ctrl+O)
    {
        let act = gio::SimpleAction::new("sideload", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| prompt_sideload_file(&ctx_c));
        window.add_action(&act);
        app.set_accels_for_action("win.sideload", &["<Control>o"]);
    }

    // win.sync-catalog (Ctrl+R)
    {
        let act = gio::SimpleAction::new("sync-catalog", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| ctx_c.trigger_catalog_sync());
        window.add_action(&act);
    }

    // win.preferences (Ctrl+,)
    {
        let act = gio::SimpleAction::new("preferences", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_preferences_dialog(&ctx_c, None));
        window.add_action(&act);
        app.set_accels_for_action("win.preferences", &["<Control>comma"]);
    }

    // win.sources
    {
        let act = gio::SimpleAction::new("sources", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_preferences_dialog(&ctx_c, Some("sources")));
        window.add_action(&act);
    }

    // win.shortcuts (Ctrl+? / Ctrl+/)
    {
        let act = gio::SimpleAction::new("shortcuts", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_shortcuts_dialog(&ctx_c));
        window.add_action(&act);
        app.set_accels_for_action(
            "win.shortcuts",
            &[
                "<Control>question",
                "<Control><Shift>question",
                "<Control>slash",
            ],
        );
    }

    // win.legal
    {
        let act = gio::SimpleAction::new("legal", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_legal_centre_dialog(&ctx_c, None));
        window.add_action(&act);
    }

    // win.about
    {
        let act = gio::SimpleAction::new("about", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_about_dialog(&ctx_c));
        window.add_action(&act);
    }

    // win.fixit-hub
    {
        let act = gio::SimpleAction::new("fixit-hub", None);
        let ctx_c = Rc::clone(ctx);
        act.connect_activate(move |_, _| open_fixit_hub_dialog(&ctx_c));
        window.add_action(&act);
    }

    // win.toggle-sidebar
    {
        let act = gio::SimpleAction::new("toggle-sidebar", None);
        let ts = Rc::clone(toggle_sidebar);
        act.connect_activate(move |_, _| ts());
        window.add_action(&act);
    }

    // win.toggle-mode + stateful win.power-mode
    {
        let act = gio::SimpleAction::new("toggle-mode", None);
        let btn = mode_toggle_btn.clone();
        act.connect_activate(move |_, _| btn.set_active(!btn.is_active()));
        window.add_action(&act);
    }
    {
        let stateful =
            gio::SimpleAction::new_stateful("power-mode", None, &ctx.is_power_mode().to_variant());
        let btn = mode_toggle_btn.clone();
        stateful.connect_activate(move |sa, _| {
            let next = !sa.state().and_then(|v| v.get::<bool>()).unwrap_or(false);
            sa.set_state(&next.to_variant());
            if btn.is_active() != next {
                btn.set_active(next);
            }
        });
        window.add_action(&stateful);
    }

    // stateful win.activity-drawer
    {
        let stateful =
            gio::SimpleAction::new_stateful("activity-drawer", None, &false.to_variant());
        let btn = activity_toggle_btn.clone();
        stateful.connect_activate(move |sa, _| {
            let next = !sa.state().and_then(|v| v.get::<bool>()).unwrap_or(false);
            sa.set_state(&next.to_variant());
            if btn.is_active() != next {
                btn.set_active(next);
            }
        });
        window.add_action(&stateful);
    }

    // win.nav-back & win.nav-forward
    {
        let act_b = gio::SimpleAction::new("nav-back", None);
        let gb = Rc::clone(go_back);
        act_b.connect_activate(move |_, _| gb());
        window.add_action(&act_b);

        let act_f = gio::SimpleAction::new("nav-forward", None);
        let gf = Rc::clone(go_forward);
        act_f.connect_activate(move |_, _| gf());
        window.add_action(&act_f);
    }

    // internal win.sync-theme-state keeps inline menu buttons synced when Preferences changes theme
    {
        let act_t = gio::SimpleAction::new("sync-theme-state", Some(glib::VariantTy::STRING));
        let sync_cb = Rc::clone(sync_theme_buttons);
        act_t.connect_activate(move |_, param| {
            if let Some(s) = param.and_then(|p| p.str()) {
                sync_cb(UiColorScheme::from_action_str(s));
            }
        });
        window.add_action(&act_t);
    }
}

fn build_root_nav_page(ctx: &Rc<AppContext>, page: NavPage) -> adw::NavigationPage {
    let root_widget: gtk4::Widget = match page {
        NavPage::Explore => build_explore_page(ctx).upcast(),
        NavPage::Installed => build_installed_page(ctx).upcast(),
        NavPage::Updates => build_updates_page(ctx).upcast(),
        NavPage::CliDev => build_cli_dev_page(ctx).upcast(),
        NavPage::StorageHealth => build_storage_doctor_page(ctx).upcast(),
        NavPage::HistoryRecovery => build_history_recovery_page(ctx).upcast(),
        NavPage::Blueprints => build_blueprints_page(ctx).upcast(),
    };
    adw::NavigationPage::builder()
        .title(page.title())
        .tag(page.as_id())
        .child(&root_widget)
        .build()
}

/// Build the multi-segment Desktop Status & Telemetry Bar + collapsible Activity & Live Console Drawer.
fn build_status_bar_and_drawer(
    ctx: &Rc<AppContext>,
) -> (gtk4::Box, gtk4::ToggleButton, gtk4::Box, ActivityUiHandles) {
    let host_is_fedora = crate::views::fixit::current_fixit_host_mode(ctx).is_fedora_family();
    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();

    // Expandable Activity Drawer + Live Console (lazily constructed on first expand)
    let drawer_widgets: Rc<RefCell<Option<(gtk4::ListBox, gtk4::TextView, gtk4::TextBuffer)>>> =
        Rc::new(RefCell::new(None));
    let drawer_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideUp)
        .reveal_child(false)
        .build();
    container.append(&drawer_revealer);

    // 36px Desktop Status & Telemetry Bar
    let status_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["boreal-status-bar"])
        .build();

    let expand_btn = gtk4::ToggleButton::builder()
        .icon_name("boreal-chevron-up-symbolic")
        .tooltip_text("Expand Activity Queue & Live Console (Ctrl+Shift+Q)")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    expand_btn.update_property(&[gtk4::accessible::Property::Label(
        "Expand activity queue and live console",
    )]);
    status_bar.append(&expand_btn);

    let status_dot = gtk4::Box::builder()
        .valign(gtk4::Align::Center)
        .css_classes(["jx-status-dot", "jx-dot-ready"])
        .build();
    status_bar.append(&status_dot);

    let summary_label = gtk4::Label::builder()
        .label("Ready · 0 background tasks")
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["caption", "dim-label"])
        .build();
    status_bar.append(&summary_label);

    let progress_bar = gtk4::ProgressBar::builder()
        .width_request(136)
        .valign(gtk4::Align::Center)
        .visible(false)
        .build();
    status_bar.append(&progress_bar);

    let pause_btn = gtk4::Button::builder()
        .label("Pause")
        .visible(false)
        .sensitive(false)
        .tooltip_text("Pause or resume active job")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    pause_btn.update_property(&[gtk4::accessible::Property::Label(
        "Pause or resume active background job",
    )]);

    let cancel_btn = gtk4::Button::builder()
        .label("Cancel")
        .visible(false)
        .sensitive(false)
        .tooltip_text("Cancel active job")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    cancel_btn.update_property(&[gtk4::accessible::Property::Label(
        "Cancel active background job",
    )]);

    status_bar.append(&pause_btn);
    status_bar.append(&cancel_btn);

    // Activity & Console pill toggle (always accessible in status bar)
    let toggle_pill_label = gtk4::Label::new(Some("Activity"));
    let act_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    act_inner.append(&gtk4::Image::from_icon_name("boreal-activity-symbolic"));
    act_inner.append(&toggle_pill_label);
    let activity_toggle_btn = gtk4::ToggleButton::builder()
        .child(&act_inner)
        .tooltip_text("Toggle Activity Queue & Live Console (Ctrl+Shift+Q)")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    activity_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle activity queue and live console",
    )]);
    status_bar.append(&activity_toggle_btn);

    // Right-hand Desktop Telemetry Strip (hidden automatically below 780sp)
    let telemetry_strip = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .valign(gtk4::Align::Center)
        .build();

    telemetry_strip.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let catalog_status_label = gtk4::Label::new(Some("Catalog"));
    let cat_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    cat_inner.append(&gtk4::Image::from_icon_name("boreal-storage-symbolic"));
    cat_inner.append(&catalog_status_label);
    let catalog_btn = gtk4::Button::builder()
        .child(&cat_inner)
        .tooltip_text("Catalog Index & Cache Settings (Ctrl+,)")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    catalog_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open catalog index and cache preferences",
    )]);
    {
        let ctx_cb = Rc::clone(ctx);
        catalog_btn.connect_clicked(move |_| open_preferences_dialog(&ctx_cb, Some("appearance")));
    }
    telemetry_strip.append(&catalog_btn);

    telemetry_strip.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let src_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    src_inner.append(&gtk4::Image::from_icon_name("boreal-repo-symbolic"));
    let has_flatpak = ctx
        .host_profile
        .borrow()
        .as_ref()
        .map(|p| p.has_flatpak)
        .unwrap_or_else(|| {
            Path::new("/var/lib/flatpak").exists() || Path::new("/usr/bin/flatpak").exists()
        });
    src_inner.append(&gtk4::Label::new(Some(sources_status_label(
        host_is_fedora,
        has_flatpak,
    ))));
    let sources_status_btn = gtk4::Button::builder()
        .child(&src_inner)
        .tooltip_text(sources_status_tooltip(host_is_fedora))
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    sources_status_btn.update_property(&[gtk4::accessible::Property::Label(sources_status_a11y(
        host_is_fedora,
    ))]);
    {
        let ctx_sb = Rc::clone(ctx);
        sources_status_btn
            .connect_clicked(move |_| open_preferences_dialog(&ctx_sb, Some("sources")));
    }
    telemetry_strip.append(&sources_status_btn);

    telemetry_strip.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let theme_status_icon =
        gtk4::Image::from_icon_name(ctx.ui_settings.borrow().color_scheme.icon_name());
    let theme_cycle_btn = gtk4::Button::builder()
        .child(&theme_status_icon)
        .tooltip_text("Cycle Color Theme (System / Dark / Light)")
        .css_classes(["flat", "boreal-status-btn"])
        .build();
    theme_cycle_btn.update_property(&[gtk4::accessible::Property::Label("Cycle color theme")]);
    {
        let ctx_tc = Rc::clone(ctx);
        theme_cycle_btn.connect_clicked(move |_| {
            let cur = ctx_tc.ui_settings.borrow().color_scheme;
            let next = match cur {
                UiColorScheme::System => UiColorScheme::Dark,
                UiColorScheme::Dark => UiColorScheme::Light,
                UiColorScheme::Light => UiColorScheme::System,
            };
            ctx_tc.set_color_scheme(next);
            ctx_tc.toast(&format!("Theme: {}", next.label()));
        });
    }
    telemetry_strip.append(&theme_cycle_btn);

    status_bar.append(&telemetry_strip);
    container.append(&status_bar);

    // Synchronize Activity pill toggle and chevron, lazily constructing drawer on first expand
    {
        let rev = drawer_revealer.clone();
        let exp = expand_btn.clone();
        let dw = Rc::clone(&drawer_widgets);
        let ctx_d = Rc::clone(ctx);
        activity_toggle_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            if active && dw.borrow().is_none() {
                let drawer_vbox = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Vertical)
                    .spacing(12)
                    .css_classes(["boreal-activity-drawer"])
                    .build();

                let hdr_row = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(8)
                    .build();
                hdr_row.append(&jx_section_overline("ACTIVITY QUEUE & LIVE CONSOLE"));
                drawer_vbox.append(&hdr_row);

                let queue_list = gtk4::ListBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .css_classes(["boxed-list"])
                    .build();
                let queue_scroll = gtk4::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .max_content_height(160)
                    .propagate_natural_height(true)
                    .child(&queue_list)
                    .build();
                drawer_vbox.append(&queue_scroll);

                let console_buffer = gtk4::TextBuffer::new(None);
                let console_view = gtk4::TextView::builder()
                    .buffer(&console_buffer)
                    .editable(false)
                    .cursor_visible(false)
                    .monospace(true)
                    .wrap_mode(gtk4::WrapMode::WordChar)
                    .build();
                let console_scroll = gtk4::ScrolledWindow::builder()
                    .min_content_height(120)
                    .max_content_height(180)
                    .child(&console_view)
                    .css_classes(["boreal-console"])
                    .build();
                let console_expander = gtk4::Expander::builder()
                    .label(">_ Live Transaction Console")
                    .expanded(false)
                    .child(&console_scroll)
                    .build();
                drawer_vbox.append(&console_expander);

                rev.set_child(Some(&drawer_vbox));
                *dw.borrow_mut() = Some((queue_list, console_view, console_buffer));
                ctx_d.sync_activity_ui();
            }
            rev.set_reveal_child(active);
            if active {
                exp.set_icon_name("boreal-chevron-down-symbolic");
                exp.set_tooltip_text(Some(
                    "Collapse Activity Queue & Live Console (Ctrl+Shift+Q)",
                ));
            } else {
                exp.set_icon_name("boreal-chevron-up-symbolic");
                exp.set_tooltip_text(Some("Expand Activity Queue & Live Console (Ctrl+Shift+Q)"));
            }
            if let Some(win) = ctx_d.window()
                && let Some(act) = win.lookup_action("activity-drawer")
                && let Ok(sa) = act.downcast::<gio::SimpleAction>()
            {
                sa.set_state(&active.to_variant());
            }
            if exp.is_active() != active {
                exp.set_active(active);
            }
        });
    }
    {
        let act_btn = activity_toggle_btn.clone();
        expand_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            if act_btn.is_active() != active {
                act_btn.set_active(active);
            }
        });
    }

    // Wire Pause & Cancel buttons against active job
    {
        let ctx_p = Rc::clone(ctx);
        pause_btn.connect_clicked(move |_| {
            let active_id = ctx_p.activity_model.borrow().active_job().map(|j| j.id);
            if let Some(id) = active_id {
                ctx_p.activity_model.borrow_mut().toggle_pause(id);
                ctx_p.sync_activity_ui();
            }
        });
    }
    {
        let ctx_c = Rc::clone(ctx);
        cancel_btn.connect_clicked(move |_| {
            let active_id = ctx_c.activity_model.borrow().active_job().map(|j| j.id);
            if let Some(id) = active_id
                && ctx_c.cancel_activity(id)
            {
                ctx_c.toast("Job canceled");
            }
        });
    }

    let handles = ActivityUiHandles {
        status_bar: status_bar.clone(),
        status_dot,
        summary_label,
        progress_bar,
        toggle_pill_label,
        catalog_status_label,
        theme_status_icon,
        pause_btn,
        cancel_btn,
        drawer_widgets,
    };

    (container, activity_toggle_btn, telemetry_strip, handles)
}

#[allow(clippy::too_many_arguments)]
fn install_global_shortcuts(
    window: &adw::ApplicationWindow,
    ctx: &Rc<AppContext>,
    search_entry: &gtk4::SearchEntry,
    mode_toggle_btn: &gtk4::ToggleButton,
    activity_toggle_btn: &gtk4::ToggleButton,
    toggle_sidebar: &Rc<dyn Fn()>,
    go_back: &Rc<dyn Fn()>,
    go_forward: &Rc<dyn Fn()>,
    ensure_power_mode: &Rc<dyn Fn()>,
    navigate_to: &Rc<dyn Fn(NavPage)>,
) {
    let controller = gtk4::ShortcutController::new();
    controller.set_scope(gtk4::ShortcutScope::Managed);
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);

    // Ctrl+K -> Focus SearchEntry
    {
        let se = search_entry.clone();
        add_shortcut(&controller, "<Control>k", move || {
            se.grab_focus();
        });
    }

    // Ctrl+Shift+D -> Toggle Standard / Power Mode
    {
        let btn = mode_toggle_btn.clone();
        add_shortcut(&controller, "<Control><Shift>d", move || {
            btn.set_active(!btn.is_active());
        });
    }

    // Ctrl+Shift+Q -> Toggle Activity Queue Drawer
    {
        let btn = activity_toggle_btn.clone();
        add_shortcut(&controller, "<Control><Shift>q", move || {
            btn.set_active(!btn.is_active());
        });
    }

    // Ctrl+R -> Trigger Catalog Refresh/Sync
    {
        let ctx_r = Rc::clone(ctx);
        add_shortcut(&controller, "<Control>r", move || {
            ctx_r.trigger_catalog_sync();
        });
    }

    // F9 -> Toggle Sidebar
    {
        let ts = Rc::clone(toggle_sidebar);
        add_shortcut(&controller, "F9", move || ts());
    }

    // Alt+Left -> NavigationView Back (pass through when already at root)
    if let Some(trigger) = gtk4::ShortcutTrigger::parse_string("<Alt>Left") {
        let nav = ctx.nav_view.clone();
        let gb = Rc::clone(go_back);
        let action = gtk4::CallbackAction::new(move |_, _| {
            if nav.navigation_stack().n_items() > 1 {
                gb();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        controller.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
    }

    // Alt+Right -> NavigationView Forward
    {
        let gf = Rc::clone(go_forward);
        add_shortcut(&controller, "<Alt>Right", move || gf());
    }

    // Alt+1 .. Alt+7 -> Direct rail navigation
    for idx in 1u8..=7u8 {
        if let Some(page) = NavPage::from_shortcut_index(idx) {
            let nav_fn = Rc::clone(navigate_to);
            let ensure_p = Rc::clone(ensure_power_mode);
            add_shortcut(&controller, &format!("<Alt>{idx}"), move || {
                if page.is_power_only() {
                    ensure_p();
                }
                nav_fn(page);
            });
        }
    }

    window.add_controller(controller);
}

fn add_shortcut(controller: &gtk4::ShortcutController, accel: &str, handler: impl Fn() + 'static) {
    if let Some(trigger) = gtk4::ShortcutTrigger::parse_string(accel) {
        let action = gtk4::CallbackAction::new(move |_, _| {
            handler();
            glib::Propagation::Stop
        });
        controller.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
    }
}

/// Save a pixel-exact PNG snapshot of the live GTK4 window via `WidgetPaintable` + `GskRenderer`
/// when `BOREAL_AUDIT_SCREENSHOT_DIR` is set during automated QA runs.
fn maybe_capture_window_snapshot(window: &adw::ApplicationWindow, filename: &str) {
    let Ok(dir) = std::env::var("BOREAL_AUDIT_SCREENSHOT_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let out_dir = Path::new(&dir);
    if std::fs::create_dir_all(out_dir).is_err() {
        return;
    }
    let w = window.width().max(1) as f64;
    let h = window.height().max(1) as f64;
    let paintable = gtk4::WidgetPaintable::new(Some(window));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, w, h);
    if let Some(node) = snapshot.to_node()
        && let Some(native) = window.native()
        && let Some(renderer) = native.renderer()
    {
        let tex = renderer.render_texture(&node, None);
        let _ = tex.save_to_png(out_dir.join(filename));
    }
}

/// Automated full-app QA walkthrough exercised under `G_DEBUG=fatal-warnings` on live Wayland.
fn schedule_smoke_audit_walkthrough(
    window: &adw::ApplicationWindow,
    ctx: &Rc<AppContext>,
    navigate_to: &Rc<dyn Fn(NavPage)>,
    mode_toggle_btn: &gtk4::ToggleButton,
    activity_toggle_btn: &gtk4::ToggleButton,
    search_entry: &gtk4::SearchEntry,
) {
    let win_weak = window.downgrade();
    let ctx_a = Rc::clone(ctx);
    let nav_a = Rc::clone(navigate_to);
    let mode_a = mode_toggle_btn.clone();
    let act_a = activity_toggle_btn.clone();
    let search_a = search_entry.clone();
    let step = Rc::new(Cell::new(0u32));

    let interval_ms = if std::env::var_os("BOREAL_AUDIT_SCREENSHOT_DIR").is_some() {
        950
    } else {
        140
    };

    glib::timeout_add_local(Duration::from_millis(interval_ms), move || {
        let Some(win) = win_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let s = step.get();
        step.set(s + 1);
        match s {
            0 => {
                if win.visible_dialog().is_some() {
                    // Fresh isolated profile: capture the first-launch welcome screen, then
                    // dismiss it (Get Started / close) before continuing the walkthrough.
                    maybe_capture_window_snapshot(&win, "00-welcome-dark.png");
                    while let Some(d) = win.visible_dialog() {
                        d.force_close();
                    }
                } else {
                    maybe_capture_window_snapshot(&win, "00-default-launch.png");
                }
                if let Some(scroll) = ctx_a
                    .nav_view
                    .visible_page()
                    .and_then(|p| p.child())
                    .and_then(|c| c.downcast::<gtk4::ScrolledWindow>().ok())
                {
                    scroll.vadjustment().set_value(580.0);
                }
            }
            1 => {
                maybe_capture_window_snapshot(&win, "01-explore-scrolled.png");
                if let Some(scroll) = ctx_a
                    .nav_view
                    .visible_page()
                    .and_then(|p| p.child())
                    .and_then(|c| c.downcast::<gtk4::ScrolledWindow>().ok())
                {
                    scroll.vadjustment().set_value(0.0);
                }
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
            }
            2 => {
                maybe_capture_window_snapshot(&win, "02-explore-light.png");
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
                ctx_a.set_explore_category_selection(1);
            }
            3 => {
                maybe_capture_window_snapshot(&win, "02b-category-games-dark.png");
                nav_a(NavPage::Installed);
            }
            4 => {
                maybe_capture_window_snapshot(&win, "03-installed-loaded.png");
                nav_a(NavPage::Updates);
            }
            5 => {
                maybe_capture_window_snapshot(&win, "04-updates-loaded.png");
                nav_a(NavPage::StorageHealth);
            }
            6 => {
                maybe_capture_window_snapshot(&win, "05-doctor-loaded.png");
                mode_a.set_active(true);
                nav_a(NavPage::CliDev);
            }
            7 => {
                maybe_capture_window_snapshot(&win, "06-cli-dev-dark.png");
                nav_a(NavPage::HistoryRecovery);
            }
            8 => nav_a(NavPage::Blueprints),
            9 => {
                // Screenshot captures keep the status bar clean; headless smoke runs still
                // exercise markup escaping in the activity drawer.
                if std::env::var_os("BOREAL_AUDIT_SCREENSHOT_DIR").is_none() {
                    let job_id = ctx_a.start_activity("Audit & <Test> Job", "flatpak");
                    ctx_a.log_activity("Line with & ampersand and <tag>");
                    ctx_a.finish_activity(job_id, true, "Done & verified");
                }
                act_a.set_active(true);
            }
            10 => {
                act_a.set_active(false);
                mode_a.set_active(false);
                search_a.set_text("firefox");
            }
            11 => {
                maybe_capture_window_snapshot(&win, "07-search-dark.png");
                search_a.set_text("");
                open_app_detail(&ctx_a, "org.mozilla.firefox");
            }
            12 => {
                maybe_capture_window_snapshot(&win, "08-detail-dark.png");
                // Re-open same app detail to verify zero duplicate-tag Adwaita-CRITICAL!
                open_app_detail(&ctx_a, "org.mozilla.firefox");
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
            }
            13 => {
                maybe_capture_window_snapshot(&win, "09-detail-light.png");
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
            }
            14 => {
                open_preferences_dialog(&ctx_a, Some("appearance"));
            }
            15 => {
                maybe_capture_window_snapshot(&win, "10-preferences-dark.png");
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_preferences_dialog(&ctx_a, Some("sources"));
            }
            16 => {
                maybe_capture_window_snapshot(&win, "11-sources-dark.png");
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_shortcuts_dialog(&ctx_a);
            }
            17 => {
                maybe_capture_window_snapshot(&win, "12-shortcuts-dark.png");
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_about_dialog(&ctx_a);
            }
            18 => {
                maybe_capture_window_snapshot(&win, "13-about-dark.png");
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_fixit_hub_dialog(&ctx_a);
            }
            19 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_fixit_dialog(
                    &ctx_a,
                    FixItScenario::MediaCodecsAndThirdParty {
                        context_note: Some("Audit OpenH264 & Third-Party Repos".to_string()),
                    },
                    FixItCallbacks::default(),
                );
            }
            20 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_fixit_dialog(
                    &ctx_a,
                    FixItScenario::BlurryElectronWayland {
                        app_id: "org.mozilla.firefox".to_string(),
                        display_name: "Firefox & Wayland".to_string(),
                    },
                    FixItCallbacks::default(),
                );
            }
            21 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_fixit_dialog(
                    &ctx_a,
                    FixItScenario::UntrustedGpgKey {
                        request: boreal_backends::GpgKeyImportRequest {
                            session_path: String::new(),
                            key_id: "No Pending Key".to_string(),
                            user_ids: vec!["Preview UID <test@example.org>".to_string()],
                            key_fingerprint: "No pending repository key import".to_string(),
                            key_url: "https://example.org/RPM-GPG-KEY".to_string(),
                            timestamp: 0,
                        },
                    },
                    FixItCallbacks::default(),
                );
            }
            22 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_tx_dialog(
                    &ctx_a,
                    TxPreviewSpec {
                        title: "Install Foo & Bar <v2>".to_string(),
                        subtitle: "Dry-run & audit preview for ~/.local/share/<app-id>".to_string(),
                        action: TxActionKind::FlatpakInstall {
                            display_name: "Foo & Bar".to_string(),
                            origin: "flathub".to_string(),
                            target: "org.example.Foo".to_string(),
                            scope: boreal_core::InstallScope::User,
                        },
                        items: vec![TxDiffItem {
                            section: TxDiffSection::Installing,
                            name: "org.example.Foo & Bar".to_string(),
                            detail: "flathub · 1.0 -> 2.0".to_string(),
                            download_bytes: 12 * 1024 * 1024,
                            disk_delta_bytes: 28 * 1024 * 1024,
                        }],
                        total_download_bytes: 12 * 1024 * 1024,
                        net_disk_delta_bytes: 28 * 1024 * 1024,
                        supports_recommends_toggle: false,
                        initial_include_recommends: false,
                        primary_button_label: "Install".to_string(),
                        destructive: false,
                    },
                );
            }
            23 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_sideload_inspector(
                    &ctx_a,
                    std::path::PathBuf::from("/tmp/nonexistent-audit.rpm"),
                    crate::perf::SideloadKind::Rpm,
                );
            }
            24 => {
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                if let Some(app) =
                    crate::views::vendor_apps::find_vendor_app(&ctx_a, "com.openai.ChatGPT")
                {
                    crate::views::vendor_apps::open_vendor_dialog(&ctx_a, app);
                }
            }
            25 => {
                maybe_capture_window_snapshot(&win, "14-vendor-chatgpt-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                if let Some(app) =
                    crate::views::vendor_apps::find_vendor_app(&ctx_a, "com.google.Antigravity")
                {
                    crate::views::vendor_apps::open_vendor_dialog(&ctx_a, app);
                }
            }
            26 => {
                maybe_capture_window_snapshot(&win, "15-vendor-antigravity-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_legal_centre_dialog(&ctx_a, Some("overview"));
            }
            27 => {
                maybe_capture_window_snapshot(&win, "16-legal-overview-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_legal_centre_dialog(&ctx_a, Some("privacy"));
            }
            28 => {
                maybe_capture_window_snapshot(&win, "17-legal-privacy-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_legal_centre_dialog(&ctx_a, Some("third_party"));
            }
            29 => {
                maybe_capture_window_snapshot(&win, "18-legal-licences-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_legal_centre_dialog(&ctx_a, Some("data"));
            }
            30 => {
                maybe_capture_window_snapshot(&win, "19-legal-data-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_legal_centre_dialog(&ctx_a, Some("diagnostics"));
            }
            31 => {
                maybe_capture_window_snapshot(&win, "20-legal-diagnostics-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_preferences_dialog(&ctx_a, Some("legal"));
            }
            32 => {
                maybe_capture_window_snapshot(&win, "21-preferences-legal-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_welcome_dialog(&ctx_a);
            }
            33 => {
                maybe_capture_window_snapshot(&win, "22-welcome-dark.png");
                while let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                println!("SMOKE_AUDIT_ALL_VIEWS_OK");
                win.close();
                return glib::ControlFlow::Break;
            }
            _ => return glib::ControlFlow::Break,
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_aware_chrome_labels_avoid_fedora_on_non_fedora_hosts() {
        assert_eq!(sources_status_label(true, true), "DNF5 · Flatpak");
        assert_eq!(sources_status_label(true, false), "DNF5");
        assert_eq!(sources_status_label(false, true), "Flatpak");
        assert_eq!(sources_status_label(false, false), "Sources");

        for label in [
            sources_rail_tooltip(false),
            fixit_rail_tooltip(false),
            search_accessible_label(false),
            sources_status_tooltip(false),
            sources_status_a11y(false),
        ] {
            assert!(
                !label.contains("Fedora") && !label.contains("DNF5"),
                "non-Fedora label should be host-neutral: {label}"
            );
        }
        assert!(fixit_rail_tooltip(true).contains("Fedora"));
        assert!(search_accessible_label(true).contains("Fedora"));
    }

    #[test]
    fn cli_about_is_host_neutral() {
        use clap::CommandFactory;
        let about = crate::perf::CliArgs::command()
            .get_about()
            .map(|s| s.to_string())
            .unwrap_or_default();
        assert!(!about.contains("Fedora"), "about text: {about}");
        assert!(about.contains("Linux"), "about text: {about}");
    }
}
