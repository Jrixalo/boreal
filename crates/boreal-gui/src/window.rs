//! Adaptive `adw::NavigationSplitView` Application Shell:
//! - Left `gtk4::ListBox` Navigation Rail with Progressive Disclosure (`Standard <-> Power`)
//!   + Quick Actions (`+ Sideload File`, `System Doctor`)
//! - Top `adw::HeaderBar` with Sidebar toggle (`F9`), live 16 ms debounced `SearchEntry` (`Ctrl+K`),
//!   Mode toggle (`Ctrl+Shift+D`), Refresh/Sync (`Ctrl+R`), and Activity Queue toggle (`Ctrl+Shift+Q`)
//! - Right `adw::NavigationView` stack (`Alt+←`) + persistent collapsible bottom Steam-Style
//!   Activity Queue Bar expanding into job list + `[>_ Live Console]` `gtk4::TextView`
//! - Global `gtk4::ShortcutController` (`Ctrl+K`, `Ctrl+Shift+D`, `Ctrl+Shift+Q`, `Ctrl+R`, `F9`, `Alt+1`..`Alt+7`).

use crate::perf::LaunchTarget;
use crate::state::{ActivityUiHandles, AppContext, NavPage};
use crate::views::detail::open_app_detail;
use crate::views::explore::{build_explore_page, build_search_results_page};
use crate::views::fixit::open_fixit_hub_dialog;
use crate::views::installed::build_installed_page;
use crate::views::power::{
    build_blueprints_page, build_cli_dev_page, build_history_recovery_page,
    open_sideload_inspector, prompt_sideload_file,
};
use crate::views::storage_doctor::build_storage_doctor_page;
use crate::views::updates::build_updates_page;
use boreal_core::SearchFilters;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// Build and wire the main `adw::ApplicationWindow` (ready for immediate Frame-1 presentation).
pub fn build_main_window(
    app: &adw::Application,
    ctx: &Rc<AppContext>,
    initial_target: LaunchTarget,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Boreal")
        .default_width(1260)
        .default_height(820)
        .width_request(360)
        .height_request(480)
        .build();
    *ctx.window.borrow_mut() = Some(window.clone());

    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(220.0)
        .max_sidebar_width(270.0)
        .sidebar_width_fraction(0.22)
        .show_content(true)
        .build();

    // Adaptive breakpoint: auto-collapse sidebar below 780sp (tiling/handheld friendly!)
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        780.0,
        adw::LengthUnit::Sp,
    ));
    bp.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    // ==================== Left Navigation Rail ====================
    let sidebar_toolbar = adw::ToolbarView::new();
    let sidebar_hdr = adw::HeaderBar::builder()
        .show_end_title_buttons(false)
        .build();
    let brand_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    brand_box.append(&gtk4::Image::from_icon_name(
        "system-software-install-symbolic",
    ));
    brand_box.append(
        &gtk4::Label::builder()
            .label("Boreal")
            .css_classes(["title-4"])
            .build(),
    );
    sidebar_hdr.set_title_widget(Some(&brand_box));
    sidebar_toolbar.add_top_bar(&sidebar_hdr);

    let sidebar_vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .vexpand(true)
        .build();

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
            .spacing(10)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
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
                .css_classes(["caption", "dim-label"])
                .valign(gtk4::Align::Center)
                .build();
            row_box.append(&p_tag);
        }

        let row = gtk4::ListBoxRow::builder()
            .child(&row_box)
            .visible(!page.is_power_only())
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

    // Quick Actions Footer in Left Rail (+ Sideload File, System Doctor)
    sidebar_vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let quick_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .margin_top(6)
        .margin_bottom(10)
        .margin_start(10)
        .margin_end(10)
        .build();

    let sideload_btn = gtk4::Button::builder().css_classes(["flat"]).build();
    let sl_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    sl_inner.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
    sl_inner.append(
        &gtk4::Label::builder()
            .label("Sideload File")
            .xalign(0.0)
            .build(),
    );
    sideload_btn.set_child(Some(&sl_inner));
    sideload_btn.update_property(&[gtk4::accessible::Property::Label(
        "Inspect and sideload a local RPM, AppImage, or Flatpak file",
    )]);
    {
        let ctx_s = Rc::clone(ctx);
        sideload_btn.connect_clicked(move |_| prompt_sideload_file(&ctx_s));
    }
    quick_box.append(&sideload_btn);

    let doctor_btn = gtk4::Button::builder().css_classes(["flat"]).build();
    let doc_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    doc_inner.append(&gtk4::Image::from_icon_name("emblem-system-symbolic"));
    doc_inner.append(
        &gtk4::Label::builder()
            .label("System Doctor")
            .xalign(0.0)
            .build(),
    );
    doctor_btn.set_child(Some(&doc_inner));
    doctor_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open System Doctor diagnostics and storage health",
    )]);
    quick_box.append(&doctor_btn);

    let fixit_btn = gtk4::Button::builder().css_classes(["flat"]).build();
    let fx_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    fx_inner.append(&gtk4::Image::from_icon_name("dialog-information-symbolic"));
    fx_inner.append(
        &gtk4::Label::builder()
            .label("Fix-It Assistant")
            .xalign(0.0)
            .build(),
    );
    fixit_btn.set_child(Some(&fx_inner));
    fixit_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open actionable Fedora Fix-It recovery workflows",
    )]);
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

    // ==================== Right Content HeaderBar & Canvas ====================
    let content_toolbar = adw::ToolbarView::new();
    let header_bar = adw::HeaderBar::new();

    // Sidebar Toggle Button (F9)
    let sidebar_toggle_btn = gtk4::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Toggle Navigation Sidebar (F9)")
        .build();
    sidebar_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle navigation sidebar",
    )]);
    header_bar.pack_start(&sidebar_toggle_btn);

    // Live SearchEntry (Ctrl+K, 16 ms debounce + generation-guarded background search)
    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Search apps, CLI tools (rg, ffmpeg), or cve:…  (Ctrl+K)")
        .hexpand(true)
        .width_chars(36)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(
        "Search Fedora apps, Flatpaks, and CLI binaries",
    )]);
    header_bar.set_title_widget(Some(&search_entry));

    // Activity Queue Toggle Pill (Ctrl+Shift+Q)
    let activity_pill_label = gtk4::Label::new(Some("Activity"));
    let activity_pill_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    activity_pill_inner.append(&gtk4::Image::from_icon_name(
        "emblem-synchronizing-symbolic",
    ));
    activity_pill_inner.append(&activity_pill_label);
    let activity_toggle_btn = gtk4::ToggleButton::builder()
        .child(&activity_pill_inner)
        .tooltip_text("Toggle Activity Queue & Live Console (Ctrl+Shift+Q)")
        .build();
    activity_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle activity queue and live console",
    )]);
    header_bar.pack_end(&activity_toggle_btn);

    // Refresh / Sync Catalog Button (Ctrl+R)
    let sync_btn = gtk4::Button::builder()
        .icon_name("view-refresh-symbolic")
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

    // Standard <-> Power/Developer Mode Toggle (Ctrl+Shift+D)
    let mode_toggle_btn = gtk4::ToggleButton::builder()
        .label("Standard")
        .tooltip_text("Switch between Standard Mode and Power/Developer Mode (Ctrl+Shift+D)")
        .build();
    mode_toggle_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle Power and Developer Mode",
    )]);
    header_bar.pack_end(&mode_toggle_btn);

    content_toolbar.add_top_bar(&header_bar);

    // ==================== Steam-Style Collapsible Activity Queue Footer ====================
    let (activity_container, activity_handles) =
        build_activity_queue_footer(ctx, &activity_pill_label, &activity_toggle_btn);
    *ctx.activity_ui.borrow_mut() = Some(activity_handles.clone());
    ctx.sync_activity_ui();

    // Center Stack: NavigationView + persistent bottom Activity Queue bar inside ToastOverlay
    let main_vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .vexpand(true)
        .build();
    ctx.nav_view.set_vexpand(true);
    main_vbox.append(&ctx.nav_view);
    main_vbox.append(&activity_container);
    ctx.toast_overlay.set_child(Some(&main_vbox));

    content_toolbar.set_content(Some(&ctx.toast_overlay));
    let content_nav_page = adw::NavigationPage::builder()
        .title("Boreal")
        .tag("content")
        .child(&content_toolbar)
        .build();
    split_view.set_content(Some(&content_nav_page));

    window.set_content(Some(&split_view));

    // ==================== Navigation & Root Page Switching ====================
    let current_nav = Rc::new(Cell::new(NavPage::Explore));
    let nav_rows = Rc::new(nav_rows);

    let navigate_to: Rc<dyn Fn(NavPage)> = {
        let ctx = Rc::clone(ctx);
        let current_nav = Rc::clone(&current_nav);
        let nav_rows = Rc::clone(&nav_rows);
        let nav_list = nav_list.clone();
        let split_view = split_view.clone();

        Rc::new(move |page: NavPage| {
            current_nav.set(page);
            if let Some(row) = nav_rows.get(&page)
                && nav_list.selected_row().as_ref() != Some(row)
            {
                nav_list.select_row(Some(row));
            }
            let root_widget: gtk4::Widget = match page {
                NavPage::Explore => build_explore_page(&ctx).upcast(),
                NavPage::Installed => build_installed_page(&ctx).upcast(),
                NavPage::Updates => build_updates_page(&ctx).upcast(),
                NavPage::CliDev => build_cli_dev_page(&ctx).upcast(),
                NavPage::StorageHealth => build_storage_doctor_page(&ctx).upcast(),
                NavPage::HistoryRecovery => build_history_recovery_page(&ctx).upcast(),
                NavPage::Blueprints => build_blueprints_page(&ctx).upcast(),
            };
            let nav_page = adw::NavigationPage::builder()
                .title(page.title())
                .tag(page.as_id())
                .child(&root_widget)
                .build();
            ctx.nav_view.replace(&[nav_page]);
            if split_view.is_collapsed() {
                split_view.set_show_content(true);
            }
        })
    };

    // Mount Frame-0 Explore immediately (off-screen pages Installed, Updates, Storage, CLI,
    // History, Blueprints are NEVER constructed before Frame-1 — strictly lazy on navigation!).
    {
        if let Some(row) = nav_rows.get(&NavPage::Explore) {
            nav_list.select_row(Some(row));
        }
        let explore_widget: gtk4::Widget = build_explore_page(ctx).upcast();
        let explore_page = adw::NavigationPage::builder()
            .title(NavPage::Explore.title())
            .tag(NavPage::Explore.as_id())
            .child(&explore_widget)
            .build();
        ctx.nav_view.replace(&[explore_page]);
    }

    // Wire sidebar list selection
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

    // Wire Quick Action: System Doctor -> Storage & Health
    {
        let navigate_c = Rc::clone(&navigate_to);
        doctor_btn.connect_clicked(move |_| navigate_c(NavPage::StorageHealth));
    }

    // Wire Sidebar Toggle (F9)
    let toggle_sidebar: Rc<dyn Fn()> = {
        let sv = split_view.clone();
        Rc::new(move || {
            if sv.is_collapsed() {
                sv.set_show_content(!sv.shows_content());
            } else {
                sv.set_collapsed(true);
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
        let navigate_m = Rc::clone(&navigate_to);
        let current_m = Rc::clone(&current_nav);
        mode_toggle_btn.connect_toggled(move |btn| {
            let cur = ctx_m.view_mode.get();
            let next_mode = if btn.is_active() != cur.is_power() {
                cur.toggle()
            } else {
                cur
            };
            ctx_m.view_mode.set(next_mode);
            btn.set_label(next_mode.label());

            for (&page, row) in nav_rows_m.iter() {
                if page.is_power_only() {
                    row.set_visible(next_mode.is_power());
                }
            }

            if !next_mode.is_power() && current_m.get().is_power_only() {
                navigate_m(NavPage::Explore);
            } else {
                // Re-render current page to reveal/hide canonical IDs & technical drawers!
                navigate_m(current_m.get());
            }
            ctx_m.toast(&format!("Switched to {} Mode", next_mode.label()));
        });
    }

    // ==================== Live 16 ms Debounced Generation-Guarded Search ====================
    {
        let ctx_s = Rc::clone(ctx);
        let pending_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        search_entry.connect_search_changed(move |entry| {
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
                    let hits = res.unwrap_or_default();
                    let results_widget = build_search_results_page(&ctx_res, &q, &hits);
                    if let Some(existing) = ctx_res.nav_view.find_page("search") {
                        existing.set_title(&format!("Search: {q}"));
                        existing.set_child(Some(&results_widget));
                    } else {
                        let page = adw::NavigationPage::builder()
                            .title(format!("Search: {q}"))
                            .tag("search")
                            .child(&results_widget)
                            .build();
                        ctx_res.nav_view.push(&page);
                    }
                });
            });
            *pending_timer.borrow_mut() = Some(source_id);
        });
    }

    // ==================== Global Keyboard Shortcuts ====================
    install_global_shortcuts(
        &window,
        ctx,
        &search_entry,
        &mode_toggle_btn,
        &activity_toggle_btn,
        &toggle_sidebar,
        &navigate_to,
    );

    // ==================== Deep-Link / Startup URI & Sideload Routing ====================
    match initial_target {
        LaunchTarget::None => {}
        LaunchTarget::AppDetail(app_id) => {
            open_app_detail(ctx, &app_id);
        }
        LaunchTarget::Search(query) => {
            search_entry.set_text(&query);
        }
        LaunchTarget::Blueprint(_) => {
            mode_toggle_btn.set_active(true);
            navigate_to(NavPage::Blueprints);
        }
        LaunchTarget::Sideload(path, kind) => {
            open_sideload_inspector(ctx, path, kind);
        }
    }

    window
}

fn build_activity_queue_footer(
    ctx: &Rc<AppContext>,
    header_pill_label: &gtk4::Label,
    header_toggle_btn: &gtk4::ToggleButton,
) -> (gtk4::Box, ActivityUiHandles) {
    let container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();

    // Expandable Steam-Style Activity Drawer + Live Console (lazily built on first expand
    // so Frame-0 never realizes a hidden gtk4::TextView or loads monospace fonts!)
    let drawer_widgets: Rc<RefCell<Option<(gtk4::ListBox, gtk4::TextBuffer)>>> =
        Rc::new(RefCell::new(None));
    let drawer_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideUp)
        .reveal_child(false)
        .build();
    container.append(&drawer_revealer);

    // Compact 44px Activity Footer Bar
    let bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["boreal-activity-bar"])
        .build();

    let expand_btn = gtk4::ToggleButton::builder()
        .icon_name("pan-up-symbolic")
        .tooltip_text("Expand Activity Queue & Live Console (Ctrl+Shift+Q)")
        .css_classes(["flat"])
        .build();
    bar.append(&expand_btn);

    let summary_label = gtk4::Label::builder()
        .label("Activity Queue idle — 0 background jobs")
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["caption"])
        .build();
    bar.append(&summary_label);

    let progress_bar = gtk4::ProgressBar::builder()
        .width_request(140)
        .valign(gtk4::Align::Center)
        .visible(false)
        .build();
    bar.append(&progress_bar);

    let pause_btn = gtk4::Button::builder()
        .label("Pause")
        .sensitive(false)
        .css_classes(["flat", "caption"])
        .build();
    let cancel_btn = gtk4::Button::builder()
        .label("Cancel")
        .sensitive(false)
        .css_classes(["flat", "caption"])
        .build();
    bar.append(&pause_btn);
    bar.append(&cancel_btn);
    container.append(&bar);

    // Synchronize HeaderBar pill toggle and footer expand chevron, lazily populating drawer once
    {
        let rev = drawer_revealer.clone();
        let exp = expand_btn.clone();
        let dw = Rc::clone(&drawer_widgets);
        let ctx_d = Rc::clone(ctx);
        header_toggle_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            if active && dw.borrow().is_none() {
                let drawer_vbox = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Vertical)
                    .spacing(10)
                    .css_classes(["boreal-activity-drawer"])
                    .build();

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
                    .label(">_ Live Console")
                    .expanded(false)
                    .child(&console_scroll)
                    .build();
                drawer_vbox.append(&console_expander);

                rev.set_child(Some(&drawer_vbox));
                *dw.borrow_mut() = Some((queue_list, console_buffer));
                ctx_d.sync_activity_ui();
            }
            rev.set_reveal_child(active);
            if exp.is_active() != active {
                exp.set_active(active);
            }
        });
    }
    {
        let hdr = header_toggle_btn.clone();
        expand_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            if hdr.is_active() != active {
                hdr.set_active(active);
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
            if let Some(id) = active_id {
                ctx_c.activity_model.borrow_mut().cancel_job(id);
                ctx_c.sync_activity_ui();
                ctx_c.toast("Job canceled");
            }
        });
    }

    let handles = ActivityUiHandles {
        summary_label,
        progress_bar,
        toggle_pill_label: header_pill_label.clone(),
        pause_btn,
        cancel_btn,
        drawer_widgets,
    };

    (container, handles)
}

fn install_global_shortcuts(
    window: &adw::ApplicationWindow,
    ctx: &Rc<AppContext>,
    search_entry: &gtk4::SearchEntry,
    mode_toggle_btn: &gtk4::ToggleButton,
    activity_toggle_btn: &gtk4::ToggleButton,
    toggle_sidebar: &Rc<dyn Fn()>,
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

    // Alt+Left -> NavigationView Back
    {
        let nav = ctx.nav_view.clone();
        add_shortcut(&controller, "<Alt>Left", move || {
            nav.pop();
        });
    }

    // Alt+1 .. Alt+7 -> Direct rail navigation
    for idx in 1u8..=7u8 {
        if let Some(page) = NavPage::from_shortcut_index(idx) {
            let nav_fn = Rc::clone(navigate_to);
            let mode_btn = mode_toggle_btn.clone();
            add_shortcut(&controller, &format!("<Alt>{idx}"), move || {
                if page.is_power_only() && !mode_btn.is_active() {
                    mode_btn.set_active(true);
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
