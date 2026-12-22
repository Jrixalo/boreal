//! Adaptive `adw::NavigationSplitView` Application Shell:
//! - Left `gtk4::ListBox` Navigation Rail with Progressive Disclosure (`Standard <-> Power`)
//!   + Quick Actions (`Sideload File`, `System Doctor`, `Fix-It Assistant`)
//! - Top `adw::HeaderBar` with Sidebar toggle (`F9`), dynamic Back button (`Alt+←`),
//!   clamped live 16 ms debounced `SearchEntry` (`Ctrl+K`, `Esc`), Mode toggle (`Ctrl+Shift+D`),
//!   Refresh/Sync (`Ctrl+R`), and Activity Queue toggle (`Ctrl+Shift+Q`)
//! - Right `adw::NavigationView` stack + persistent collapsible bottom Steam-Style
//!   Activity Queue Bar expanding into job list + `[>_ Live Console]` `gtk4::TextView`
//! - Global `gtk4::ShortcutController` (`Ctrl+K`, `Ctrl+Shift+D`, `Ctrl+Shift+Q`, `Ctrl+R`,
//!   `F9`, `Alt+←`, `Alt+1`..`Alt+7`).

use crate::perf::LaunchTarget;
use crate::state::{ActivityUiHandles, AppContext, NavPage, ViewMode};
use crate::views::detail::open_app_detail;
use crate::views::explore::{build_explore_page, build_search_results_page};
use crate::views::fixit::{
    FixItCallbacks, FixItScenario, open_fixit_dialog, open_fixit_hub_dialog,
};
use crate::views::installed::build_installed_page;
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
    smoke_audit_views: bool,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Boreal")
        .default_width(1260)
        .default_height(820)
        .width_request(360)
        .height_request(480)
        .build();
    window.add_css_class("jx");
    ctx.set_window(&window);

    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(220.0)
        .max_sidebar_width(270.0)
        .sidebar_width_fraction(0.22)
        .show_content(true)
        .build();

    let narrow_mode = Rc::new(Cell::new(false));
    let user_collapsed = Rc::new(Cell::new(false));

    // Adaptive breakpoint: auto-collapse sidebar below 780sp (tiling/handheld friendly)
    // while preserving the user's wide-window sidebar toggle without trapping them in collapsed mode.
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        780.0,
        adw::LengthUnit::Sp,
    ));
    {
        let sv = split_view.clone();
        let narrow = Rc::clone(&narrow_mode);
        bp.connect_apply(move |_| {
            narrow.set(true);
            sv.set_collapsed(true);
            sv.set_show_content(true);
        });
    }
    {
        let sv = split_view.clone();
        let narrow = Rc::clone(&narrow_mode);
        let u_col = Rc::clone(&user_collapsed);
        bp.connect_unapply(move |_| {
            narrow.set(false);
            sv.set_collapsed(u_col.get());
            sv.set_show_content(true);
        });
    }
    window.add_breakpoint(bp);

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
        .build();
    let brand_icon = gtk4::Image::builder()
        .icon_name("system-software-install-symbolic")
        .css_classes(["accent"])
        .build();
    brand_box.append(&brand_icon);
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

    // Quick Actions Footer in Left Rail (Sideload File, System Doctor, Fix-It Assistant)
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

    // Explicit HeaderBar Back Button (Alt+←), visible whenever NavigationView stack depth > 1
    let back_btn = gtk4::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Back (Alt+←)")
        .visible(false)
        .build();
    back_btn.update_property(&[gtk4::accessible::Property::Label("Go back")]);
    header_bar.pack_start(&back_btn);

    {
        let nav_stack = ctx.nav_view.navigation_stack();
        back_btn.set_visible(nav_stack.n_items() > 1);
        let back_c = back_btn.clone();
        nav_stack.connect_items_changed(move |model, _, _, _| {
            back_c.set_visible(model.n_items() > 1);
        });
    }
    {
        let nav = ctx.nav_view.clone();
        back_btn.connect_clicked(move |_| {
            nav.pop();
        });
    }

    // Clamped Live SearchEntry (Ctrl+K, 16 ms debounce + generation-guarded background search)
    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Search apps, CLI tools (rg, ffmpeg), or cve:… (Ctrl+K)")
        .hexpand(true)
        .width_chars(18)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(
        "Search Fedora apps, Flatpaks, and CLI binaries",
    )]);
    let search_clamp = adw::Clamp::builder()
        .maximum_size(460)
        .tightening_threshold(300)
        .child(&search_entry)
        .build();
    header_bar.set_title_widget(Some(&search_clamp));

    // Activity Queue Toggle Pill (Ctrl+Shift+Q)
    let activity_pill_label = gtk4::Label::new(Some("Activity"));
    let activity_pill_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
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
    *ctx.activity_ui.borrow_mut() = Some(activity_handles);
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

    // ==================== Search Suppression & Navigation Helpers ====================
    let suppress_search = Rc::new(Cell::new(false));
    let pending_search_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let clear_search_silently: Rc<dyn Fn()> = {
        let ctx_cs = Rc::clone(ctx);
        let entry_cs = search_entry.clone();
        let suppress_cs = Rc::clone(&suppress_search);
        let timer_cs = Rc::clone(&pending_search_timer);
        Rc::new(move || {
            if let Some(old_timer) = timer_cs.borrow_mut().take() {
                old_timer.remove();
            }
            ctx_cs.search_debounce.bump("");
            if !entry_cs.text().is_empty() {
                suppress_cs.set(true);
                entry_cs.set_text("");
                suppress_cs.set(false);
            }
        })
    };

    let current_nav = Rc::new(Cell::new(NavPage::Explore));
    let nav_rows = Rc::new(nav_rows);

    let navigate_to: Rc<dyn Fn(NavPage)> = {
        let ctx = Rc::clone(ctx);
        let current_nav = Rc::clone(&current_nav);
        let nav_rows = Rc::clone(&nav_rows);
        let nav_list = nav_list.clone();
        let split_view = split_view.clone();
        let clear_search = Rc::clone(&clear_search_silently);

        Rc::new(move |page: NavPage| {
            clear_search();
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
        })
    };

    // Mount Frame-0 Explore immediately (off-screen pages Installed, Updates, Storage, CLI,
    // History, Blueprints are NEVER constructed before Frame-1 — strictly lazy on navigation!).
    {
        if let Some(row) = nav_rows.get(&NavPage::Explore) {
            nav_list.select_row(Some(row));
        }
        let explore_page = build_root_nav_page(ctx, NavPage::Explore);
        ctx.nav_view.replace(&[explore_page]);
    }

    // Wire sidebar list selection (switching to a different root page)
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

    // Clicking the already-selected sidebar row while deep inside a Detail or Search page
    // pops cleanly back to that root page (and reveals content on collapsed narrow windows).
    {
        let ctx_a = Rc::clone(ctx);
        let nav_rows_a = Rc::clone(&nav_rows);
        let navigate_a = Rc::clone(&navigate_to);
        let current_a = Rc::clone(&current_nav);
        let clear_search_a = Rc::clone(&clear_search_silently);
        let search_a = search_entry.clone();
        let split_a = split_view.clone();
        nav_list.connect_row_activated(move |_, row| {
            for (&page, candidate) in nav_rows_a.iter() {
                if candidate == row {
                    if current_a.get() == page {
                        if ctx_a.nav_view.navigation_stack().n_items() > 1 {
                            clear_search_a();
                            if ctx_a.nav_view.find_page(page.as_id()).is_some() {
                                ctx_a.nav_view.pop_to_tag(page.as_id());
                            } else {
                                navigate_a(page);
                            }
                        } else if !search_a.text().is_empty() {
                            clear_search_a();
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

    // Wire Sidebar Toggle (F9 / HeaderBar button)
    let toggle_sidebar: Rc<dyn Fn()> = {
        let sv = split_view.clone();
        let narrow = Rc::clone(&narrow_mode);
        let u_col = Rc::clone(&user_collapsed);
        let win_weak = window.downgrade();
        Rc::new(move || {
            let is_narrow = narrow.get()
                || win_weak
                    .upgrade()
                    .is_some_and(|w| w.width() > 0 && w.width() < 780);
            if is_narrow {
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

    // Helper to enter Power Mode directly without a redundant root re-render (used by Alt+4/6/7 & Blueprints)
    let suppress_mode_toggle = Rc::new(Cell::new(false));
    let ensure_power_mode: Rc<dyn Fn()> = {
        let ctx_ep = Rc::clone(ctx);
        let nav_rows_ep = Rc::clone(&nav_rows);
        let mode_btn_ep = mode_toggle_btn.clone();
        let suppress_ep = Rc::clone(&suppress_mode_toggle);
        Rc::new(move || {
            if ctx_ep.is_power_mode() {
                return;
            }
            ctx_ep.view_mode.set(ViewMode::Power);
            suppress_ep.set(true);
            mode_btn_ep.set_active(true);
            mode_btn_ep.set_label(ViewMode::Power.label());
            suppress_ep.set(false);
            for (&page, row) in nav_rows_ep.iter() {
                if page.is_power_only() {
                    row.set_visible(true);
                }
            }
            ctx_ep.toast("Switched to Power Mode");
        })
    };

    // Wire Standard <-> Power/Developer Mode Toggle (Ctrl+Shift+D)
    {
        let ctx_m = Rc::clone(ctx);
        let nav_rows_m = Rc::clone(&nav_rows);
        let nav_list_m = nav_list.clone();
        let navigate_m = Rc::clone(&navigate_to);
        let current_m = Rc::clone(&current_nav);
        let suppress_m = Rc::clone(&suppress_mode_toggle);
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
            btn.set_label(next_mode.label());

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
                // At root: switch away from power-only page if needed, or re-render root cleanly.
                navigate_m(target_root);
            } else {
                // Viewing a pushed Search or Detail page: preserve the visible page stack while
                // refreshing the underlying root page for the new ViewMode.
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
            ctx_m.toast(&format!("Switched to {} Mode", next_mode.label()));
        });
    }

    // ==================== Live 16 ms Debounced Generation-Guarded Search ====================
    {
        let ctx_s = Rc::clone(ctx);
        let pending_timer = Rc::clone(&pending_search_timer);
        let suppress_c = Rc::clone(&suppress_search);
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

    // ==================== Global Keyboard Shortcuts ====================
    install_global_shortcuts(
        &window,
        ctx,
        &search_entry,
        &mode_toggle_btn,
        &activity_toggle_btn,
        &toggle_sidebar,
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

    glib::timeout_add_local(Duration::from_millis(140), move || {
        let Some(win) = win_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let s = step.get();
        step.set(s + 1);
        match s {
            0 => {
                // Verify Light & Dark live JX theme switching
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
                ctx_a.toast("Audit: Light & <Special> Theme");
            }
            1 => {
                adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
                nav_a(NavPage::Installed);
            }
            2 => nav_a(NavPage::Updates),
            3 => nav_a(NavPage::StorageHealth),
            4 => {
                mode_a.set_active(true);
                nav_a(NavPage::CliDev);
            }
            5 => nav_a(NavPage::HistoryRecovery),
            6 => nav_a(NavPage::Blueprints),
            7 => {
                // Expand Activity Drawer + populate console with special markup chars
                let job_id = ctx_a.start_activity("Audit & <Test> Job", "flatpak");
                ctx_a.log_activity("Line with & ampersand and <tag>");
                ctx_a.finish_activity(job_id, true, "Done & verified");
                act_a.set_active(true);
            }
            8 => {
                act_a.set_active(false);
                search_a.set_text("firefox");
            }
            9 => {
                open_app_detail(&ctx_a, "org.mozilla.firefox");
            }
            10 => {
                // Re-open same app detail to verify zero duplicate-tag Adwaita-CRITICAL!
                open_app_detail(&ctx_a, "org.mozilla.firefox");
            }
            11 => {
                // Toggle Standard <-> Power while viewing Detail!
                mode_a.set_active(false);
            }
            12 => {
                open_fixit_hub_dialog(&ctx_a);
            }
            13 => {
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
            14 => {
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
            15 => {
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
            16 => {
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
            17 => {
                if let Some(d) = win.visible_dialog() {
                    d.force_close();
                }
                open_sideload_inspector(
                    &ctx_a,
                    std::path::PathBuf::from("/tmp/nonexistent-audit.rpm"),
                    crate::perf::SideloadKind::Rpm,
                );
            }
            18 => {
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
    let drawer_widgets: Rc<RefCell<Option<(gtk4::ListBox, gtk4::TextView, gtk4::TextBuffer)>>> =
        Rc::new(RefCell::new(None));
    let drawer_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideUp)
        .reveal_child(false)
        .build();
    container.append(&drawer_revealer);

    // Compact 44px Activity Footer Bar
    let bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["boreal-activity-bar"])
        .build();

    let expand_btn = gtk4::ToggleButton::builder()
        .icon_name("pan-up-symbolic")
        .tooltip_text("Expand Activity Queue & Live Console (Ctrl+Shift+Q)")
        .css_classes(["flat"])
        .build();
    expand_btn.update_property(&[gtk4::accessible::Property::Label(
        "Expand activity queue and live console",
    )]);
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
        .tooltip_text("Pause or resume active background job")
        .sensitive(false)
        .visible(false)
        .css_classes(["flat", "caption"])
        .build();
    pause_btn.update_property(&[gtk4::accessible::Property::Label(
        "Pause or resume active background job",
    )]);
    let cancel_btn = gtk4::Button::builder()
        .label("Cancel")
        .tooltip_text("Cancel active background job")
        .sensitive(false)
        .visible(false)
        .css_classes(["flat", "caption"])
        .build();
    cancel_btn.update_property(&[gtk4::accessible::Property::Label(
        "Cancel active background job",
    )]);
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
                    .spacing(12)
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
                *dw.borrow_mut() = Some((queue_list, console_view, console_buffer));
                ctx_d.sync_activity_ui();
            }
            rev.set_reveal_child(active);
            exp.set_icon_name(if active {
                "pan-down-symbolic"
            } else {
                "pan-up-symbolic"
            });
            exp.set_tooltip_text(Some(if active {
                "Collapse Activity Queue & Live Console (Ctrl+Shift+Q)"
            } else {
                "Expand Activity Queue & Live Console (Ctrl+Shift+Q)"
            }));
            exp.update_property(&[gtk4::accessible::Property::Label(if active {
                "Collapse activity queue and live console"
            } else {
                "Expand activity queue and live console"
            })]);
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

    // Wire Pause & real Cancel buttons against active job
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
        summary_label,
        progress_bar,
        toggle_pill_label: header_pill_label.clone(),
        pause_btn,
        cancel_btn,
        drawer_widgets,
    };

    (container, handles)
}

#[allow(clippy::too_many_arguments)]
fn install_global_shortcuts(
    window: &adw::ApplicationWindow,
    ctx: &Rc<AppContext>,
    search_entry: &gtk4::SearchEntry,
    mode_toggle_btn: &gtk4::ToggleButton,
    activity_toggle_btn: &gtk4::ToggleButton,
    toggle_sidebar: &Rc<dyn Fn()>,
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

    // Alt+Left -> NavigationView Back (do not swallow when already at root)
    {
        let nav = ctx.nav_view.clone();
        add_conditional_shortcut(&controller, "<Alt>Left", move || {
            if nav.navigation_stack().n_items() > 1 {
                nav.pop();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }

    // Alt+1 .. Alt+7 -> Direct rail navigation without double-rendering on Power switch
    for idx in 1u8..=7u8 {
        if let Some(page) = NavPage::from_shortcut_index(idx) {
            let nav_fn = Rc::clone(navigate_to);
            let ensure_power = Rc::clone(ensure_power_mode);
            add_shortcut(&controller, &format!("<Alt>{idx}"), move || {
                if page.is_power_only() {
                    ensure_power();
                }
                nav_fn(page);
            });
        }
    }

    window.add_controller(controller);
}

fn add_shortcut(controller: &gtk4::ShortcutController, accel: &str, handler: impl Fn() + 'static) {
    add_conditional_shortcut(controller, accel, move || {
        handler();
        glib::Propagation::Stop
    });
}

fn add_conditional_shortcut(
    controller: &gtk4::ShortcutController,
    accel: &str,
    handler: impl Fn() -> glib::Propagation + 'static,
) {
    if let Some(trigger) = gtk4::ShortcutTrigger::parse_string(accel) {
        let action = gtk4::CallbackAction::new(move |_, _| handler());
        controller.add_shortcut(gtk4::Shortcut::new(Some(trigger), Some(action)));
    }
}
