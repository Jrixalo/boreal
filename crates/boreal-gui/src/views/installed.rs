// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Unified Installed Library View across Flatpak, explicit RPM, Homebrew, Managed AppImages,
//! and CLI tools — styled to Jrixalo Design System v2.0.1 ("Frosted Espresso").
//!
//! - Zero main-thread blocking I/O: SQLite catalog reads and live `FlatpakBackend` disk scans run
//!   inside `tokio::task::spawn_blocking` via `ctx.spawn_bg(...)`.
//! - Generation-guarded loading prevents stale async callbacks from overwriting or duplicating rows.
//! - Canonical + lowercase Flatpak deduplication with automatic installed-size backfill.
//! - Horizontal scrolling filter chips (`All`, `Flatpak`, `RPM`, `Homebrew`, `AppImage`, `CLI`,
//!   `Updates Available`) and explicit `"Show more (+200)"` pagination instead of silent truncation.
//! - Keyed catalog-reload and post-transaction refresh hooks guarded by weak widget references.

use crate::state::{AppContext, format_bytes, primary_source_badge};
use crate::views::detail::open_app_detail;
use crate::views::widgets::{
    attach_app_context_menu, build_app_icon_tile, build_pill, jx_alert, jx_empty_state,
    jx_section_overline, jx_stat_card, plain_action_row, plain_pref_group,
};
use boreal_backends::{
    AppImageBackend, DevToolBackend, DevToolRecord, DevToolsBackend, FlatpakBackend,
    InstalledFlatpakRef, LocalAppImageBackend, ManagedAppImage,
};
use boreal_core::{AppKind, BorealPaths, CatalogDb, SourceKind, source_bits, strip_desktop_suffix};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const PAGE_SIZE: usize = 200;

#[derive(Debug, Clone)]
struct InstalledItem {
    canonical_id: String,
    display_name: String,
    summary: String,
    source_label: String,
    app_kind: AppKind,
    is_flatpak: bool,
    is_rpm: bool,
    is_homebrew: bool,
    is_appimage: bool,
    is_cli: bool,
    has_update: bool,
    size_bytes: u64,
    icon_local_path: Option<String>,
    categories: Vec<String>,
    /// Extra Flatpak app IDs associated with this catalog row for canonical deduplication.
    flatpak_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstalledFilter {
    All,
    Flatpak,
    Rpm,
    Homebrew,
    AppImage,
    Cli,
    Updates,
}

#[derive(Debug)]
struct InstalledLoadResult {
    items: Vec<InstalledItem>,
    warnings: Vec<String>,
}

/// Build the Unified Installed Library page.
pub fn build_installed_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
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
    title_col.append(&jx_section_overline("INSTALLED SOFTWARE"));
    title_col.append(
        &gtk4::Label::builder()
            .label("Installed Software")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Manage Flatpaks, Fedora RPMs, Homebrew tools, AppImages, and CLI packages.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    header_box.append(&title_col);

    // Search + Refresh toolbar aligned cleanly on the right
    let controls_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk4::Align::Center)
        .build();

    let quick_filter = gtk4::SearchEntry::builder()
        .placeholder_text("Filter installed software…")
        .width_chars(24)
        .valign(gtk4::Align::Center)
        .build();
    quick_filter.update_property(&[gtk4::accessible::Property::Label(
        "Filter installed software",
    )]);
    controls_row.append(&quick_filter);

    let refresh_content = adw::ButtonContent::builder()
        .icon_name("boreal-sync-symbolic")
        .label("Refresh")
        .build();
    let refresh_btn = gtk4::Button::builder()
        .child(&refresh_content)
        .tooltip_text("Rescan installed Flatpaks, RPMs, Homebrew tools, and managed AppImages")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    controls_row.append(&refresh_btn);
    header_box.append(&controls_row);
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

    // ==================== Horizontal Scrolling Filter Chips ====================
    let chips_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let c_all = make_radio_chip("All", None, true);
    let c_fp = make_radio_chip("Flatpak", Some(&c_all), false);
    let c_rpm = make_radio_chip("RPM", Some(&c_all), false);
    let c_brew = make_radio_chip("Homebrew", Some(&c_all), false);
    let c_appimage = make_radio_chip("AppImage", Some(&c_all), false);
    let c_cli = make_radio_chip("CLI", Some(&c_all), false);
    let c_upd = make_radio_chip("Updates Available", Some(&c_all), false);

    for chip in [&c_all, &c_fp, &c_rpm, &c_brew, &c_appimage, &c_cli, &c_upd] {
        chips_row.append(chip);
    }

    let chips_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&chips_row)
        .build();
    outer.append(&chips_scroller);

    // Status line with tabular-nums count & inline spinner for background refreshes
    let status_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let inline_spinner = gtk4::Spinner::builder()
        .spinning(false)
        .visible(false)
        .valign(gtk4::Align::Center)
        .build();
    status_row.append(&inline_spinner);
    let count_lbl = gtk4::Label::builder()
        .label("Scanning installed Flatpaks, RPMs, Homebrew & AppImages…")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .hexpand(true)
        .css_classes(["dim-label", "caption", "jx-mono"])
        .build();
    status_row.append(&count_lbl);
    outer.append(&status_row);

    let warnings_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .visible(false)
        .build();
    outer.append(&warnings_box);

    let list_container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    outer.append(&list_container);

    // ==================== Reactive State ====================
    let items_store: Rc<RefCell<Vec<InstalledItem>>> = Rc::new(RefCell::new(Vec::new()));
    let warnings_store: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let active_filter: Rc<Cell<InstalledFilter>> = Rc::new(Cell::new(InstalledFilter::All));
    let display_limit: Rc<Cell<usize>> = Rc::new(Cell::new(PAGE_SIZE));
    let generation: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let is_loading: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    type RenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: RenderSlot = Rc::new(RefCell::new(None));

    // Weak widget handles so closures registered on AppContext never pin detached widget trees.
    let ctx_weak = Rc::downgrade(ctx);
    let outer_weak = outer.downgrade();
    let stats_weak = stats_flow.downgrade();
    let list_weak = list_container.downgrade();
    let warnings_weak = warnings_box.downgrade();
    let count_weak = count_lbl.downgrade();
    let filter_weak = quick_filter.downgrade();
    let c_all_weak = c_all.downgrade();
    let refresh_weak = refresh_btn.downgrade();
    let spinner_weak = inline_spinner.downgrade();

    let render_list: Rc<dyn Fn()> = {
        let ctx_weak = ctx_weak.clone();
        let stats_weak = stats_weak.clone();
        let list_weak = list_weak.clone();
        let warnings_weak = warnings_weak.clone();
        let count_weak = count_weak.clone();
        let filter_weak = filter_weak.clone();
        let c_all_weak = c_all_weak.clone();
        let items_store = Rc::clone(&items_store);
        let warnings_store = Rc::clone(&warnings_store);
        let active_filter = Rc::clone(&active_filter);
        let display_limit = Rc::clone(&display_limit);
        let is_loading = Rc::clone(&is_loading);
        let render_slot_weak = Rc::downgrade(&render_slot);

        Rc::new(move || {
            let (
                Some(ctx),
                Some(stats_flow),
                Some(list_container),
                Some(warnings_box),
                Some(count_lbl),
                Some(quick_filter),
            ) = (
                ctx_weak.upgrade(),
                stats_weak.upgrade(),
                list_weak.upgrade(),
                warnings_weak.upgrade(),
                count_weak.upgrade(),
                filter_weak.upgrade(),
            )
            else {
                return;
            };

            while let Some(ch) = list_container.first_child() {
                list_container.remove(&ch);
            }
            while let Some(ch) = warnings_box.first_child() {
                warnings_box.remove(&ch);
            }

            let all = items_store.borrow();
            let warnings = warnings_store.borrow();

            // Render summary stat cards
            render_installed_stats(&stats_flow, &all, is_loading.get());

            if !warnings.is_empty() {
                let detail = warnings.join("\n");
                warnings_box.append(&jx_alert(
                    "warning",
                    "boreal-warning-symbolic",
                    "Some Installed Sources Reported Warnings",
                    Some(&detail),
                ));
                warnings_box.set_visible(true);
            } else {
                warnings_box.set_visible(false);
            }

            if is_loading.get() && all.is_empty() {
                count_lbl.set_label("Scanning installed Flatpaks, RPMs, Homebrew & AppImages…");
                let spinner_card = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(12)
                    .halign(gtk4::Align::Center)
                    .margin_top(24)
                    .margin_bottom(24)
                    .build();
                spinner_card.append(&gtk4::Spinner::builder().spinning(true).build());
                spinner_card.append(
                    &gtk4::Label::builder()
                        .label("Scanning installed software across all backends…")
                        .css_classes(["dim-label"])
                        .build(),
                );
                list_container.append(&spinner_card);
                return;
            }

            let filter = active_filter.get();
            let q = quick_filter.text().trim().to_ascii_lowercase();

            let matched: Vec<&InstalledItem> = all
                .iter()
                .filter(|item| matches_installed_filter(item, filter, &q))
                .collect();

            if all.is_empty() {
                count_lbl.set_label("Showing 0 of 0 installed");
                let ctx_sync = Rc::clone(&ctx);
                list_container.append(&jx_empty_state(
                    "boreal-installed-symbolic",
                    "No Installed Software Indexed Yet",
                    "Sync the local Boreal catalog to index installed RPMs, Flatpaks, Homebrew formulae, and managed AppImages.",
                    Some(("Sync Catalog", Box::new(move || ctx_sync.trigger_catalog_sync()))),
                ));
                return;
            }

            if matched.is_empty() {
                count_lbl.set_label(&format!("Showing 0 of {} installed", all.len()));
                let filter_reset = filter_weak.clone();
                let c_all_reset = c_all_weak.clone();
                let af_reset = Rc::clone(&active_filter);
                let dl_reset = Rc::clone(&display_limit);
                let slot_reset = render_slot_weak.clone();
                list_container.append(&jx_empty_state(
                    "boreal-search-symbolic",
                    "No Installed Apps Match Filter",
                    "No installed software matches your current category filter or search query.",
                    Some((
                        "Clear Filters",
                        Box::new(move || {
                            af_reset.set(InstalledFilter::All);
                            dl_reset.set(PAGE_SIZE);
                            if let Some(entry) = filter_reset.upgrade()
                                && !entry.text().is_empty()
                            {
                                entry.set_text("");
                            }
                            if let Some(chip) = c_all_reset.upgrade()
                                && !chip.is_active()
                            {
                                chip.set_active(true);
                            }
                            if let Some(slot) = slot_reset.upgrade()
                                && let Some(cb) = slot.borrow().clone()
                            {
                                cb();
                            }
                        }),
                    )),
                ));
                return;
            }

            let limit = display_limit.get();
            let total_matched = matched.len();
            let shown = total_matched.min(limit);

            if total_matched == all.len() {
                count_lbl.set_label(&format!("Showing {} of {} installed", shown, all.len()));
            } else {
                count_lbl.set_label(&format!(
                    "Showing {} of {} matching ({} installed)",
                    shown,
                    total_matched,
                    all.len()
                ));
            }

            let group = plain_pref_group("", None);
            for item in matched.iter().take(limit) {
                let subtitle = if item.summary.is_empty() {
                    item.canonical_id.as_str()
                } else {
                    item.summary.as_str()
                };
                let row = plain_action_row(&item.display_name, Some(subtitle));
                row.set_title_lines(1);
                row.set_subtitle_lines(1);
                row.set_activatable(true);

                let icon_tile = build_app_icon_tile(
                    &ctx,
                    item.icon_local_path.clone(),
                    item.canonical_id.clone(),
                    Some(item.source_label.clone()),
                    item.app_kind,
                    &item.categories,
                    32,
                );
                row.add_prefix(&icon_tile);

                if item.has_update {
                    row.add_suffix(&build_pill("Update", "pill-warn", Some("Update available")));
                }
                if item.size_bytes > 0 {
                    let size_txt = format_bytes(item.size_bytes);
                    let size_pill = build_pill(
                        &size_txt,
                        "pill-muted",
                        Some(&format!("Installed size {size_txt}")),
                    );
                    size_pill.add_css_class("jx-mono");
                    row.add_suffix(&size_pill);
                }
                let (src_txt, src_css) = primary_source_badge(&item.source_label);
                row.add_suffix(&build_pill(src_txt, src_css, None));
                {
                    let ctx_cm = Rc::clone(&ctx);
                    attach_app_context_menu(
                        &ctx,
                        &row,
                        &item.canonical_id,
                        &item.display_name,
                        move |cid| open_app_detail(&ctx_cm, &cid),
                    );
                }
                row.add_suffix(
                    &gtk4::Image::builder()
                        .icon_name("boreal-chevron-right-symbolic")
                        .css_classes(["dim-label"])
                        .build(),
                );

                let ctx_c = Rc::clone(&ctx);
                let id = item.canonical_id.clone();
                row.connect_activated(move |_| open_app_detail(&ctx_c, &id));
                group.add(&row);
            }
            list_container.append(&group);

            if total_matched > limit {
                let remaining = total_matched - limit;
                let step = remaining.min(PAGE_SIZE);
                let more_group = plain_pref_group("", None);
                let more_sub = format!("Showing {shown} of {total_matched} installed");
                let more_row = plain_action_row(&format!("Show more (+{step})"), Some(&more_sub));
                more_row.set_activatable(true);

                let more_btn = gtk4::Button::builder()
                    .label(format!("Show more (+{step})"))
                    .valign(gtk4::Align::Center)
                    .css_classes(["jx-btn-secondary"])
                    .tooltip_text(format!("Load {step} more of {remaining} remaining items"))
                    .build();

                let dl_more = Rc::clone(&display_limit);
                let slot_more = render_slot_weak.clone();
                let trigger_more = Rc::new(move || {
                    dl_more.set(dl_more.get().saturating_add(PAGE_SIZE));
                    if let Some(slot) = slot_more.upgrade()
                        && let Some(cb) = slot.borrow().clone()
                    {
                        cb();
                    }
                });
                {
                    let cb = Rc::clone(&trigger_more);
                    more_btn.connect_clicked(move |_| cb());
                }
                {
                    let cb = Rc::clone(&trigger_more);
                    more_row.connect_activated(move |_| cb());
                }

                more_row.add_suffix(&more_btn);
                more_group.add(&more_row);
                list_container.append(&more_group);
            }
        })
    };
    *render_slot.borrow_mut() = Some(Rc::clone(&render_list));

    // Wire filter chips & search box (resetting pagination cleanly on filter changes)
    for (chip, mode) in [
        (&c_all, InstalledFilter::All),
        (&c_fp, InstalledFilter::Flatpak),
        (&c_rpm, InstalledFilter::Rpm),
        (&c_brew, InstalledFilter::Homebrew),
        (&c_appimage, InstalledFilter::AppImage),
        (&c_cli, InstalledFilter::Cli),
        (&c_upd, InstalledFilter::Updates),
    ] {
        let af = Rc::clone(&active_filter);
        let dl = Rc::clone(&display_limit);
        let render = Rc::clone(&render_list);
        chip.connect_toggled(move |b| {
            if b.is_active() {
                af.set(mode);
                dl.set(PAGE_SIZE);
                render();
            }
        });
    }
    {
        let dl = Rc::clone(&display_limit);
        let render = Rc::clone(&render_list);
        let _keep_slot = Rc::clone(&render_slot);
        quick_filter.connect_search_changed(move |_| {
            let _ = &_keep_slot;
            dl.set(PAGE_SIZE);
            render();
        });
    }

    // Load installed items strictly off the GTK main thread with generation guarding
    let load_items: Rc<dyn Fn()> = {
        let ctx_weak = ctx_weak.clone();
        let outer_weak = outer_weak.clone();
        let refresh_weak = refresh_weak.clone();
        let spinner_weak = spinner_weak.clone();
        let items_store = Rc::clone(&items_store);
        let warnings_store = Rc::clone(&warnings_store);
        let generation = Rc::clone(&generation);
        let is_loading = Rc::clone(&is_loading);
        let render_list = Rc::clone(&render_list);

        Rc::new(move || {
            let (Some(ctx), Some(_outer)) = (ctx_weak.upgrade(), outer_weak.upgrade()) else {
                return;
            };

            let req_gen = generation.get().wrapping_add(1);
            generation.set(req_gen);
            is_loading.set(true);

            if let Some(btn) = refresh_weak.upgrade() {
                btn.set_sensitive(false);
            }
            if let Some(sp) = spinner_weak.upgrade() {
                sp.set_visible(true);
                sp.set_spinning(true);
            }
            render_list();

            let paths = ctx.paths.clone();
            let outer_done = outer_weak.clone();
            let refresh_done = refresh_weak.clone();
            let spinner_done = spinner_weak.clone();
            let items_done = Rc::clone(&items_store);
            let warnings_done = Rc::clone(&warnings_store);
            let gen_done = Rc::clone(&generation);
            let loading_done = Rc::clone(&is_loading);
            let render_done = Rc::clone(&render_list);

            ctx.spawn_bg(
                async move {
                    // Run synchronous SQLite & Flatpak filesystem scans on Tokio's blocking pool
                    let (catalog_items, fp_refs, mut warnings) =
                        tokio::task::spawn_blocking(move || {
                            let mut w = Vec::new();
                            let cat = read_catalog_installed(&paths);
                            let fp = match FlatpakBackend::new().list_installed_refs(false) {
                                Ok(refs) => refs,
                                Err(err) => {
                                    w.push(format!("Flatpak scan failed: {err}"));
                                    Vec::new()
                                }
                            };
                            (cat, fp, w)
                        })
                        .await
                        .unwrap_or_else(|err| {
                            (
                                Vec::new(),
                                Vec::new(),
                                vec![format!("Background installed scan failed: {err}")],
                            )
                        });

                    let dev_tools = match DevToolsBackend::new().list_installed_tools().await {
                        Ok(tools) => tools,
                        Err(err) => {
                            warnings.push(format!("DevTools / Homebrew probe failed: {err}"));
                            Vec::new()
                        }
                    };

                    let appimages = match LocalAppImageBackend::new().list_managed().await {
                        Ok(imgs) => imgs,
                        Err(err) => {
                            warnings.push(format!("Managed AppImage probe failed: {err}"));
                            Vec::new()
                        }
                    };

                    let merged =
                        merge_installed_items(catalog_items, fp_refs, dev_tools, appimages);
                    InstalledLoadResult {
                        items: merged,
                        warnings,
                    }
                },
                move |res| {
                    // Ignore stale async completion from superseded load() invocations
                    if gen_done.get() != req_gen {
                        return;
                    }
                    if outer_done.upgrade().is_none() {
                        return;
                    }
                    loading_done.set(false);
                    if let Some(btn) = refresh_done.upgrade() {
                        btn.set_sensitive(true);
                    }
                    if let Some(sp) = spinner_done.upgrade() {
                        sp.set_spinning(false);
                        sp.set_visible(false);
                    }
                    *items_done.borrow_mut() = res.items;
                    *warnings_done.borrow_mut() = res.warnings;
                    render_done();
                },
            );
        })
    };

    {
        let load = Rc::clone(&load_items);
        refresh_btn.connect_clicked(move |_| load());
    }

    // Register keyed catalog-reload & post-tx hooks with weak widget guard
    {
        let outer_guard = outer.downgrade();
        let load = Rc::clone(&load_items);
        ctx.register_reload_hook_keyed("installed", move || {
            if outer_guard.upgrade().is_some() {
                load();
            }
        });
    }
    {
        let outer_guard = outer.downgrade();
        let load = Rc::clone(&load_items);
        ctx.register_tx_hook_keyed("installed", move || {
            if outer_guard.upgrade().is_some() {
                load();
            }
        });
    }

    load_items();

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

fn render_installed_stats(flow: &gtk4::FlowBox, items: &[InstalledItem], loading: bool) {
    while let Some(ch) = flow.first_child() {
        flow.remove(&ch);
    }

    let total = items.len();
    let fp_count = items.iter().filter(|i| i.is_flatpak).count();
    let rpm_count = items.iter().filter(|i| i.is_rpm).count();
    let upd_count = items.iter().filter(|i| i.has_update).count();
    let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();

    let total_note = if loading && total == 0 {
        "Scanning backends…".to_string()
    } else if total_bytes > 0 {
        format!("{} indexed footprint", format_bytes(total_bytes))
    } else {
        "All managed sources".to_string()
    };

    let upd_note = if upd_count > 0 {
        "Ready in Updates view"
    } else {
        "All current"
    };

    let cards = [
        jx_stat_card("TOTAL INSTALLED", &total.to_string(), Some(&total_note)),
        jx_stat_card("FLATPAKS", &fp_count.to_string(), Some("Sandboxed apps")),
        jx_stat_card("RPMS", &rpm_count.to_string(), Some("Native packages")),
        jx_stat_card("UPDATES AVAILABLE", &upd_count.to_string(), Some(upd_note)),
    ];

    for card in cards {
        flow.insert(&card, -1);
        if let Some(child) = card.parent() {
            child.set_focusable(false);
        }
    }
}

fn read_catalog_installed(paths: &BorealPaths) -> Vec<InstalledItem> {
    let Ok(db) = CatalogDb::open_current(paths) else {
        return Vec::new();
    };
    let Ok(apps) = db.list_installed_apps() else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(apps.len());
    for a in apps {
        // Match `boreal status` / `boreal search --installed`: runtimes and libraries
        // are support rows, not installed apps.
        if matches!(a.app_kind, AppKind::Runtime | AppKind::Library) {
            continue;
        }
        let is_fp = (a.installed_mask
            & (source_bits::FLATPAK_FLATHUB
                | source_bits::FLATPAK_FEDORA_OCI
                | source_bits::FLATPAK_OTHER))
            != 0;
        let is_rpm =
            (a.installed_mask & (source_bits::RPM_FEDORA | source_bits::RPM_THIRDPARTY)) != 0;
        let is_homebrew = (a.installed_mask & source_bits::HOMEBREW) != 0;
        let is_appimage = (a.installed_mask & source_bits::APPIMAGE) != 0;
        let is_cli = matches!(
            a.app_kind,
            AppKind::Console | AppKind::CliCurated | AppKind::CliTool
        );

        let mut size_bytes: u64 = 0;
        let mut flatpak_ids = Vec::new();
        if let Ok(pkgs) = db.get_packages_for_app(a.app_id) {
            for p in pkgs.into_iter().filter(|p| p.is_installed) {
                if p.install_bytes > 0 {
                    size_bytes = size_bytes.saturating_add(p.install_bytes as u64);
                }
                if p.source_kind == SourceKind::Flatpak && !p.pkg_name.trim().is_empty() {
                    flatpak_ids.push(p.pkg_name);
                }
            }
        }

        let source_label = if is_fp {
            if a.installed_mask & source_bits::FLATPAK_FLATHUB != 0 {
                "Flathub"
            } else if a.installed_mask & source_bits::FLATPAK_FEDORA_OCI != 0 {
                "Fedora Flatpak"
            } else {
                "Flatpak"
            }
        } else if is_rpm {
            "Fedora RPM"
        } else if is_homebrew {
            "Homebrew"
        } else if is_appimage {
            "AppImage"
        } else {
            "Installed"
        };

        out.push(InstalledItem {
            canonical_id: a.canonical_id,
            display_name: a.display_name,
            summary: a.summary,
            source_label: source_label.to_string(),
            app_kind: a.app_kind,
            is_flatpak: is_fp,
            is_rpm,
            is_homebrew,
            is_appimage,
            is_cli,
            has_update: a.has_update,
            size_bytes,
            icon_local_path: a.icon_local_path,
            categories: a.categories,
            flatpak_ids,
        });
    }
    out
}

fn canonical_dedup_key(id: &str) -> String {
    strip_desktop_suffix(id.trim()).to_ascii_lowercase()
}

/// Merge catalog-indexed installed apps with live Flatpak refs, DevTools/Homebrew tools,
/// and managed AppImages without duplicates, backfilling real Flatpak sizes onto catalog
/// rows whenever the catalog size is `0`.
fn merge_installed_items(
    catalog_items: Vec<InstalledItem>,
    live_flatpaks: Vec<InstalledFlatpakRef>,
    dev_tools: Vec<DevToolRecord>,
    appimages: Vec<ManagedAppImage>,
) -> Vec<InstalledItem> {
    let mut merged: Vec<InstalledItem> = Vec::with_capacity(
        catalog_items.len() + live_flatpaks.len() + dev_tools.len() + appimages.len(),
    );
    let mut key_to_idx: HashMap<String, usize> = HashMap::new();

    for item in catalog_items {
        let primary_key = canonical_dedup_key(&item.canonical_id);
        let existing_idx = key_to_idx.get(&primary_key).copied().or_else(|| {
            item.flatpak_ids
                .iter()
                .find_map(|fp_id| key_to_idx.get(&canonical_dedup_key(fp_id)).copied())
        });

        if let Some(idx) = existing_idx {
            let dst = &mut merged[idx];
            dst.is_flatpak |= item.is_flatpak;
            dst.is_rpm |= item.is_rpm;
            dst.is_homebrew |= item.is_homebrew;
            dst.is_appimage |= item.is_appimage;
            dst.is_cli |= item.is_cli;
            dst.has_update |= item.has_update;
            if dst.size_bytes == 0 && item.size_bytes > 0 {
                dst.size_bytes = item.size_bytes;
            }
            if dst.icon_local_path.is_none() {
                dst.icon_local_path = item.icon_local_path;
            }
            for fp_id in item.flatpak_ids {
                key_to_idx.insert(canonical_dedup_key(&fp_id), idx);
            }
        } else {
            let idx = merged.len();
            if !primary_key.is_empty() {
                key_to_idx.insert(primary_key, idx);
            }
            for fp_id in &item.flatpak_ids {
                let fp_key = canonical_dedup_key(fp_id);
                if !fp_key.is_empty() {
                    key_to_idx.insert(fp_key, idx);
                }
            }
            merged.push(item);
        }
    }

    for r in live_flatpaks {
        let fp_key = canonical_dedup_key(&r.app_id);
        if fp_key.is_empty() {
            continue;
        }
        if let Some(&idx) = key_to_idx.get(&fp_key) {
            let existing = &mut merged[idx];
            existing.is_flatpak = true;
            if existing.size_bytes == 0 && r.install_bytes > 0 {
                existing.size_bytes = r.install_bytes;
            }
            if (existing.source_label.is_empty() || existing.source_label == "Installed")
                && !r.origin.trim().is_empty()
            {
                existing.source_label = r.origin;
            }
        } else {
            let idx = merged.len();
            let name = r.app_id.rsplit('.').next().unwrap_or(&r.app_id).to_string();
            let source_label = if r.origin.trim().is_empty() {
                "Flatpak".to_string()
            } else {
                r.origin.clone()
            };
            merged.push(InstalledItem {
                canonical_id: r.app_id.clone(),
                display_name: name,
                summary: format!("Flatpak ({} · {})", source_label, r.scope.as_str()),
                source_label,
                app_kind: AppKind::Desktop,
                is_flatpak: true,
                is_rpm: false,
                is_homebrew: false,
                is_appimage: false,
                is_cli: false,
                has_update: false,
                size_bytes: r.install_bytes,
                icon_local_path: None,
                categories: Vec::new(),
                flatpak_ids: vec![r.app_id],
            });
            key_to_idx.insert(fp_key, idx);
        }
    }

    for t in dev_tools {
        let cid = format!("{}:{}", t.provider, t.name);
        let key = canonical_dedup_key(&cid);
        let is_homebrew = t.provider.eq_ignore_ascii_case("homebrew");
        if let Some(&idx) = key_to_idx.get(&key) {
            let existing = &mut merged[idx];
            existing.is_cli = true;
            existing.is_homebrew |= is_homebrew;
        } else {
            let idx = merged.len();
            let summary = match &t.description {
                Some(desc) if !desc.trim().is_empty() => {
                    format!("{} {} — {}", t.provider, t.version, desc.trim())
                }
                _ => format!("{} {}", t.provider, t.version),
            };
            merged.push(InstalledItem {
                canonical_id: cid,
                display_name: t.name,
                summary,
                source_label: t.provider,
                app_kind: AppKind::CliTool,
                is_flatpak: false,
                is_rpm: false,
                is_homebrew,
                is_appimage: false,
                is_cli: true,
                has_update: false,
                size_bytes: 0,
                icon_local_path: None,
                categories: Vec::new(),
                flatpak_ids: Vec::new(),
            });
            key_to_idx.insert(key, idx);
        }
    }

    for img in appimages {
        let cid = format!("appimage:{}", img.id);
        let key = canonical_dedup_key(&cid);
        if let Some(&idx) = key_to_idx.get(&key) {
            let existing = &mut merged[idx];
            existing.is_appimage = true;
            if existing.size_bytes == 0 && img.disk_bytes > 0 {
                existing.size_bytes = img.disk_bytes;
            }
            if existing.icon_local_path.is_none() {
                existing.icon_local_path = img.icon_path.map(|p| p.display().to_string());
            }
        } else {
            let idx = merged.len();
            merged.push(InstalledItem {
                canonical_id: cid,
                display_name: img.name,
                summary: format!("Managed AppImage ({})", img.binary_path.display()),
                source_label: "AppImage".to_string(),
                app_kind: AppKind::Desktop,
                is_flatpak: false,
                is_rpm: false,
                is_homebrew: false,
                is_appimage: true,
                is_cli: false,
                has_update: false,
                size_bytes: img.disk_bytes,
                icon_local_path: img.icon_path.map(|p| p.display().to_string()),
                categories: Vec::new(),
                flatpak_ids: Vec::new(),
            });
            key_to_idx.insert(key, idx);
        }
    }

    let kind_rank = |item: &InstalledItem| -> u8 {
        if !item.is_cli && item.app_kind == AppKind::Desktop {
            0
        } else if !item.is_cli {
            1
        } else {
            2
        }
    };

    merged.sort_by(|a, b| {
        kind_rank(a)
            .cmp(&kind_rank(b))
            .then_with(|| {
                a.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.display_name.to_ascii_lowercase())
            })
            .then_with(|| {
                a.canonical_id
                    .to_ascii_lowercase()
                    .cmp(&b.canonical_id.to_ascii_lowercase())
            })
    });
    merged
}

fn matches_installed_filter(item: &InstalledItem, filter: InstalledFilter, query: &str) -> bool {
    let kind_ok = match filter {
        InstalledFilter::All => true,
        InstalledFilter::Flatpak => item.is_flatpak,
        InstalledFilter::Rpm => item.is_rpm,
        InstalledFilter::Homebrew => item.is_homebrew,
        InstalledFilter::AppImage => item.is_appimage,
        InstalledFilter::Cli => item.is_cli,
        InstalledFilter::Updates => item.has_update,
    };
    if !kind_ok {
        return false;
    }
    if query.is_empty() {
        true
    } else {
        item.display_name.to_ascii_lowercase().contains(query)
            || item.canonical_id.to_ascii_lowercase().contains(query)
            || item.summary.to_ascii_lowercase().contains(query)
            || item.source_label.to_ascii_lowercase().contains(query)
    }
}

fn make_radio_chip(
    label: &str,
    group: Option<&gtk4::ToggleButton>,
    active: bool,
) -> gtk4::ToggleButton {
    let btn = gtk4::ToggleButton::builder()
        .label(label)
        .active(active)
        .css_classes(["boreal-filter-chip"])
        .build();
    if let Some(g) = group {
        btn.set_group(Some(g));
    }
    btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Filter installed apps: {label}"
    ))]);
    btn
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_backends::AppImagePayloadKind;
    use boreal_core::InstallScope;
    use std::path::PathBuf;

    fn sample_catalog_flatpak(id: &str, name: &str, size_bytes: u64) -> InstalledItem {
        InstalledItem {
            canonical_id: id.to_string(),
            display_name: name.to_string(),
            summary: format!("{name} summary"),
            source_label: "Flathub".to_string(),
            app_kind: AppKind::Desktop,
            is_flatpak: true,
            is_rpm: false,
            is_homebrew: false,
            is_appimage: false,
            is_cli: false,
            has_update: false,
            size_bytes,
            icon_local_path: None,
            categories: Vec::new(),
            flatpak_ids: vec![id.to_string()],
        }
    }

    fn sample_live_flatpak(app_id: &str, install_bytes: u64) -> InstalledFlatpakRef {
        InstalledFlatpakRef {
            app_id: app_id.to_string(),
            arch: "x86_64".to_string(),
            branch: "stable".to_string(),
            is_runtime: false,
            scope: InstallScope::System,
            origin: "flathub".to_string(),
            commit: "deadbeef".to_string(),
            runtime: None,
            sdk: None,
            command: None,
            eol: None,
            install_bytes,
            metadata_path: PathBuf::from("/var/lib/flatpak/app/test/metadata"),
        }
    }

    #[test]
    fn merge_deduplicates_flatpaks_case_insensitively_and_backfills_zero_size() {
        let cat = vec![
            sample_catalog_flatpak("org.gimp.GIMP.desktop", "GIMP", 0),
            sample_catalog_flatpak("org.mozilla.firefox", "Firefox", 250_000_000),
        ];
        let live_fp = vec![
            sample_live_flatpak("org.gimp.gimp", 180_000_000),
            sample_live_flatpak("org.mozilla.firefox", 190_000_000),
            sample_live_flatpak("com.obsproject.Studio", 310_000_000),
        ];

        let merged = merge_installed_items(cat, live_fp, Vec::new(), Vec::new());
        assert_eq!(merged.len(), 3);

        let gimp = merged
            .iter()
            .find(|i| i.display_name == "GIMP")
            .expect("GIMP present");
        assert_eq!(gimp.size_bytes, 180_000_000);

        let ff = merged
            .iter()
            .find(|i| i.display_name == "Firefox")
            .expect("Firefox present");
        assert_eq!(ff.size_bytes, 250_000_000);

        let obs = merged
            .iter()
            .find(|i| i.canonical_id == "com.obsproject.Studio")
            .expect("OBS added");
        assert_eq!(obs.size_bytes, 310_000_000);
    }

    #[test]
    fn filter_supports_homebrew_and_appimage_categories() {
        let dev = vec![DevToolRecord {
            provider: "homebrew".to_string(),
            name: "ripgrep".to_string(),
            version: "14.1.0".to_string(),
            description: Some("Fast search".to_string()),
            path: None,
        }];
        let imgs = vec![ManagedAppImage {
            id: "obsidian".to_string(),
            name: "Obsidian".to_string(),
            binary_path: PathBuf::from("/home/u/.local/share/boreal/appimages/obsidian.AppImage"),
            extracted_dir: None,
            desktop_file_path: PathBuf::from("/home/u/.local/share/applications/obsidian.desktop"),
            icon_path: None,
            sha256_hex: "00".to_string(),
            payload_kind: AppImagePayloadKind::Type2SquashFs,
            installed_at: 1000,
            disk_bytes: 95_000_000,
        }];

        let merged = merge_installed_items(Vec::new(), Vec::new(), dev, imgs);
        assert_eq!(merged.len(), 2);

        let brew_hits: Vec<_> = merged
            .iter()
            .filter(|i| matches_installed_filter(i, InstalledFilter::Homebrew, ""))
            .collect();
        assert_eq!(brew_hits.len(), 1);
        assert_eq!(brew_hits[0].display_name, "ripgrep");

        let appimage_hits: Vec<_> = merged
            .iter()
            .filter(|i| matches_installed_filter(i, InstalledFilter::AppImage, ""))
            .collect();
        assert_eq!(appimage_hits.len(), 1);
        assert_eq!(appimage_hits[0].display_name, "Obsidian");
        assert_eq!(appimage_hits[0].size_bytes, 95_000_000);
    }

    #[test]
    fn catalog_installed_read_and_flatpak_size_backfill_roundtrip() {
        use boreal_core::{AppRecord, CatalogBuilder, PackageRecord, TrustTier};

        let root =
            std::env::temp_dir().join(format!("boreal-gui-installed-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = BorealPaths::from_root(&root);

        let mut builder = CatalogBuilder::begin(&paths).expect("begin catalog");
        let app_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: "org.gnome.Calculator".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Calculator".to_string(),
                name_norm: "calculator".to_string(),
                name_en: "Calculator".to_string(),
                summary: "Perform arithmetic".to_string(),
                summary_en: "Perform arithmetic".to_string(),
                description_md: None,
                developer_name: None,
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("GPL-3.0-or-later".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: None,
                verify_detail: None,
                source_mask: source_bits::FLATPAK_FLATHUB,
                installed_mask: source_bits::FLATPAK_FLATHUB,
                has_update: true,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: Vec::new(),
                categories: Vec::new(),
                keywords: Vec::new(),
                oars_rating_json: None,
                popularity_score: 50.0,
                desktop_id: None,
                aliases: Vec::new(),
                updated_at: 1000,
            })
            .expect("insert app");
        builder
            .insert_package(&PackageRecord {
                package_id: 0,
                app_id,
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                pkg_name: "org.gnome.Calculator".to_string(),
                pkg_name_norm: "org.gnome.calculator".to_string(),
                arch: "x86_64".to_string(),
                scope: InstallScope::System,
                branch: "stable".to_string(),
                ref_string: "app/org.gnome.Calculator/x86_64/stable".to_string(),
                is_installed: true,
                installed_evr: Some("47.0".to_string()),
                available_evr: Some("47.1".to_string()),
                has_update: true,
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
            })
            .expect("insert pkg");
        builder.finish().expect("finish catalog");

        let cat_items = read_catalog_installed(&paths);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(cat_items.len(), 1);
        assert_eq!(cat_items[0].size_bytes, 0);
        assert!(cat_items[0].is_flatpak);
        assert!(cat_items[0].has_update);

        let live_fp = vec![sample_live_flatpak("org.gnome.calculator", 42_000_000)];
        let merged = merge_installed_items(cat_items, live_fp, Vec::new(), Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].size_bytes, 42_000_000);
        assert!(matches_installed_filter(
            &merged[0],
            InstalledFilter::Updates,
            ""
        ));
    }

    #[test]
    fn merge_sorts_desktop_apps_ahead_of_cli_tools() {
        let cat = vec![
            InstalledItem {
                canonical_id: "cli:7zip".to_string(),
                display_name: "7zip".to_string(),
                summary: "Archive utility".to_string(),
                source_label: "Fedora RPM".to_string(),
                app_kind: AppKind::Console,
                is_flatpak: false,
                is_rpm: true,
                is_homebrew: false,
                is_appimage: false,
                is_cli: true,
                has_update: false,
                size_bytes: 2_000_000,
                icon_local_path: None,
                categories: Vec::new(),
                flatpak_ids: Vec::new(),
            },
            sample_catalog_flatpak("org.mozilla.firefox", "Firefox", 250_000_000),
        ];

        let merged = merge_installed_items(cat, Vec::new(), Vec::new(), Vec::new());
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].display_name, "Firefox");
        assert_eq!(merged[1].display_name, "7zip");
    }

    #[test]
    fn catalog_installed_excludes_runtime_and_library_rows() {
        use boreal_core::{AppRecord, CatalogBuilder, TrustTier};

        let root = std::env::temp_dir().join(format!(
            "boreal-gui-installed-runtime-filter-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = BorealPaths::from_root(&root);

        let make = |id: &str, name: &str, kind: AppKind, installed: bool| AppRecord {
            app_id: 0,
            canonical_id: id.to_string(),
            app_kind: kind,
            display_name: name.to_string(),
            name_norm: name.to_ascii_lowercase(),
            name_en: name.to_string(),
            summary: format!("{name} summary"),
            summary_en: format!("{name} summary"),
            description_md: None,
            developer_name: None,
            homepage_url: None,
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: None,
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: None,
            verify_detail: None,
            source_mask: source_bits::FLATPAK_FLATHUB,
            installed_mask: if installed {
                source_bits::FLATPAK_FLATHUB
            } else {
                0
            },
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: Vec::new(),
            keywords: Vec::new(),
            oars_rating_json: None,
            popularity_score: 50.0,
            desktop_id: None,
            aliases: Vec::new(),
            updated_at: 1000,
        };

        let mut builder = CatalogBuilder::begin(&paths).expect("begin catalog");
        builder
            .insert_app(&make(
                "org.example.Desktop",
                "Desktop App",
                AppKind::Desktop,
                true,
            ))
            .expect("insert desktop");
        builder
            .insert_app(&make("org.example.Addon", "Addon", AppKind::Addon, true))
            .expect("insert addon");
        builder
            .insert_app(&make(
                "org.freedesktop.Platform",
                "Runtime",
                AppKind::Runtime,
                true,
            ))
            .expect("insert runtime");
        builder
            .insert_app(&make(
                "org.example.Library",
                "Library",
                AppKind::Library,
                true,
            ))
            .expect("insert library");
        builder
            .insert_app(&make(
                "org.example.Uninstalled",
                "Uninstalled",
                AppKind::Desktop,
                false,
            ))
            .expect("insert uninstalled");
        builder.finish().expect("finish catalog");

        let items = read_catalog_installed(&paths);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .any(|i| i.canonical_id == "org.example.Desktop")
        );
        assert!(items.iter().any(|i| i.canonical_id == "org.example.Addon"));
        assert!(
            !items
                .iter()
                .any(|i| matches!(i.app_kind, AppKind::Runtime | AppKind::Library))
        );
    }
}
