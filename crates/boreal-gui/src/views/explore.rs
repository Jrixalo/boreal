// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Explore Storefront View (Jrixalo Design System v2.0.1 — "Frosted Espresso"):
//! - Live curated tab strip loaded from `data/curated.d/*.yaml` + `~/.config/boreal/curated.d/`
//!   respecting `audience: power` disclosure and zero-leak `gio::File::monitor_directory` live
//!   YAML hot-reload (scheduled strictly after Frame-1)
//! - Multi-facet filter pill bar (`Verified`, `Strict Sandbox`, `Wayland Native`, `FOSS`,
//!   `Zero Anti-Features`, `CLI Tools`, `Flatpak`, `RPM`) with Explore-local generation guarding,
//!   single-query batched reset, and seamless tab switching
//! - Responsive Hero pick banner + `gtk4::FlowBox` cards rendered instantaneously on Frame-0
//!   from `home_cache` with symbolic placeholders (ZERO synchronous raster I/O before paint)
//! - Below-the-fold curated sections & 4-icon-per-frame background icon decoding strictly AFTER Frame-1
//! - Single unified empty-catalog `jx_empty_state` card with `"Sync Software Catalog"` primary CTA
//! - Reusable live Search Results page with explicit error callout (`jx_alert("danger", ...)`).

use crate::icons::{build_category_artwork_image, normalize_curated_icon};
use crate::state::{
    AppContext, CuratedSection, CuratedTab, curated_watch_dirs, load_curated_tabs_for_paths,
    primary_source_badge, source_mask_labels, trust_tier_badge,
};
use crate::views::detail::open_app_detail;
use crate::views::widgets::{
    apply_safe_ellipsize, build_app_icon_tile, build_home_card, build_pill, build_search_hit_card,
    jx_alert, jx_empty_state, jx_section_overline,
};
use boreal_core::{
    CATEGORY_BUCKETS, CategoryShowcase, HomeCardDto, SearchFilters, SearchHit, source_bits,
};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

const FLATPAK_SOURCE_MASK: i64 =
    source_bits::FLATPAK_FLATHUB | source_bits::FLATPAK_FEDORA_OCI | source_bits::FLATPAK_OTHER;
const RPM_SOURCE_MASK: i64 = source_bits::RPM_FEDORA | source_bits::RPM_THIRDPARTY;

/// Snapshot of active Explore filter chips.
#[derive(Debug, Clone, Default)]
struct ExploreFilterSelection {
    search_filters: SearchFilters,
    flatpak_only: bool,
    rpm_only: bool,
}

impl ExploreFilterSelection {
    fn active_count(&self) -> usize {
        usize::from(self.search_filters.verified_only)
            + usize::from(self.search_filters.strict_sandbox_only)
            + usize::from(self.search_filters.wayland_only)
            + usize::from(self.search_filters.foss_only)
            + usize::from(self.search_filters.zero_anti_features)
            + usize::from(self.search_filters.cli_only)
            + usize::from(self.flatpak_only)
            + usize::from(self.rpm_only)
            + usize::from(self.search_filters.category.is_some())
    }

    fn is_any_active(&self) -> bool {
        self.active_count() > 0
    }
}

/// Whether the current host is Fedora-family (for host-aware storefront labels/content).
pub fn host_is_fedora_family(ctx: &AppContext) -> bool {
    crate::views::fixit::current_fixit_host_mode(ctx).is_fedora_family()
}

/// Filter curated YAML tabs according to the active view mode and host family: hides
/// `audience: power` tabs in Standard mode and Fedora-only tabs (e.g. `fedora-picks`) on
/// non-Fedora hosts.
pub fn visible_curated_tabs(
    tabs: &[CuratedTab],
    power_mode: bool,
    is_fedora_host: bool,
) -> Vec<CuratedTab> {
    tabs.iter()
        .filter(|t| {
            (power_mode || !t.audience.trim().eq_ignore_ascii_case("power"))
                && (is_fedora_host || !t.id.eq_ignore_ascii_case("fedora-picks"))
        })
        .cloned()
        .collect()
}

/// Filter search hits by Flatpak / RPM source-mask toggles and apply the display cap.
pub fn apply_source_mask_filters(
    hits: &mut Vec<SearchHit>,
    flatpak_only: bool,
    rpm_only: bool,
    max_results: usize,
) {
    if flatpak_only || rpm_only {
        let mut allowed_mask = 0i64;
        if flatpak_only {
            allowed_mask |= FLATPAK_SOURCE_MASK;
        }
        if rpm_only {
            allowed_mask |= RPM_SOURCE_MASK;
        }
        hits.retain(|hit| (hit.source_mask & allowed_mask) != 0);
    }
    hits.truncate(max_results);
}

/// Build the primary Explore page (rendered immediately on Frame-0 from `home_cache`).
pub fn build_explore_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let clamp = adw::Clamp::builder()
        .maximum_size(1280)
        .tightening_threshold(800)
        .child(&outer)
        .build();

    // 1. Unified Storefront Sub-Header: Segmented Category Tabs (left) + Compact Filters Toggle (right)
    let top_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    let tab_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .build();
    let tab_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .halign(gtk4::Align::Start)
        .css_classes(["boreal-subbar"])
        .build();
    tab_scroller.set_child(Some(&tab_bar));
    top_row.append(&tab_scroller);

    let filter_btn_label = gtk4::Label::new(Some("Filters"));
    let filter_btn_inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    filter_btn_inner.append(&gtk4::Image::from_icon_name("boreal-filter-symbolic"));
    filter_btn_inner.append(&filter_btn_label);
    let filter_drawer_btn = gtk4::ToggleButton::builder()
        .child(&filter_btn_inner)
        .valign(gtk4::Align::Center)
        .tooltip_text("Show or hide catalog facet filters")
        .css_classes(["boreal-filter-toggle"])
        .build();
    filter_drawer_btn.update_property(&[gtk4::accessible::Property::Label(
        "Toggle catalog facet filters",
    )]);
    top_row.append(&filter_drawer_btn);
    outer.append(&top_row);

    // 2. Collapsible Multi-Facet Filter Bar (slides open smoothly only when toggled)
    let filter_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .margin_top(2)
        .build();

    let f_verified = make_filter_chip("Verified", "Filter verified publishers only");
    let f_sandbox = make_filter_chip("Strict Sandbox", "Filter strict sandbox Flatpaks");
    let f_wayland = make_filter_chip("Wayland Native", "Filter Wayland native applications");
    let f_foss = make_filter_chip("FOSS", "Filter Free and Open Source software");
    let f_zero_af = make_filter_chip("Zero Anti-Features", "Hide apps with anti-features");
    let f_cli = make_filter_chip("CLI Tools", "Filter terminal and CLI tools");
    let f_flatpak = make_filter_chip("Flatpak", "Filter Flatpak applications");
    let f_rpm = make_filter_chip("RPM", "Filter native Fedora RPM packages");

    // Category dropdown: bucket taxonomy ("All" + CATEGORY_BUCKETS labels).
    let cat_model = gtk4::StringList::new(&["All Categories"]);
    for bucket in CATEGORY_BUCKETS {
        cat_model.append(bucket.label);
    }
    let cat_dropdown = gtk4::DropDown::builder()
        .model(&cat_model)
        .selected(0)
        .valign(gtk4::Align::Center)
        .tooltip_text("Filter by category")
        .build();
    cat_dropdown.update_property(&[gtk4::accessible::Property::Label("Filter by category")]);
    ctx.set_explore_category_dropdown(&cat_dropdown);
    let clear_filters_btn = gtk4::Button::builder()
        .label("Reset")
        .css_classes(["flat", "caption"])
        .visible(false)
        .build();
    clear_filters_btn.update_property(&[gtk4::accessible::Property::Label(
        "Reset all active catalog filters",
    )]);

    for chip in [
        &f_verified,
        &f_sandbox,
        &f_wayland,
        &f_foss,
        &f_zero_af,
        &f_cli,
        &f_flatpak,
        &f_rpm,
    ] {
        filter_box.append(chip);
    }
    filter_box.append(&cat_dropdown);
    filter_box.append(&clear_filters_btn);

    let filter_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .child(&filter_box)
        .build();
    let filter_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(140)
        .reveal_child(false)
        .child(&filter_scroll)
        .build();
    {
        let rev = filter_revealer.clone();
        filter_drawer_btn.connect_toggled(move |btn| {
            rev.set_reveal_child(btn.is_active());
        });
    }
    outer.append(&filter_revealer);

    // 3. Dynamic content container (either Curated Storefront OR Filtered Catalog).
    let content_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();
    outer.append(&content_box);

    let initial_visible_tabs = visible_curated_tabs(
        &ctx.curated_tabs.borrow(),
        ctx.is_power_mode(),
        host_is_fedora_family(ctx),
    );
    let default_tab = ctx.ui_settings.borrow().default_explore_tab.clone();
    let initial_tab = if default_tab == "categories" {
        "categories".to_string()
    } else if initial_visible_tabs.iter().any(|tab| tab.id == default_tab) {
        default_tab
    } else {
        initial_visible_tabs
            .first()
            .map(|tab| tab.id.clone())
            .unwrap_or_else(|| "featured".to_string())
    };
    let active_tab_id: Rc<RefCell<String>> = Rc::new(RefCell::new(initial_tab));
    let render_epoch: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    // Explore-local generation counter so filter chips never collide with HeaderBar search!
    let filter_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let batching_filters: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let chip_weaks = [
        f_verified.downgrade(),
        f_sandbox.downgrade(),
        f_wayland.downgrade(),
        f_foss.downgrade(),
        f_zero_af.downgrade(),
        f_cli.downgrade(),
        f_flatpak.downgrade(),
        f_rpm.downgrade(),
    ];

    let cat_dropdown_weak = cat_dropdown.downgrade();
    let read_filters: Rc<dyn Fn() -> ExploreFilterSelection> = {
        let chips = chip_weaks.clone();
        Rc::new(move || {
            let active = |idx: usize| chips[idx].upgrade().is_some_and(|b| b.is_active());
            let flatpak_only = active(6);
            let rpm_only = active(7);
            let category = cat_dropdown_weak.upgrade().and_then(|dd| {
                let sel = dd.selected();
                (sel > 0)
                    .then(|| {
                        CATEGORY_BUCKETS
                            .get((sel - 1) as usize)
                            .map(|b| b.id.to_string())
                    })
                    .flatten()
            });
            ExploreFilterSelection {
                search_filters: SearchFilters {
                    verified_only: active(0),
                    strict_sandbox_only: active(1),
                    wayland_only: active(2),
                    foss_only: active(3),
                    zero_anti_features: active(4),
                    cli_only: active(5),
                    category,
                    // Category/filtered browsing pages through the full result set
                    // (see "Show more" below); 2000 covers every realistic bucket.
                    limit: 2000,
                    ..SearchFilters::default()
                },
                flatpak_only,
                rpm_only,
            }
        })
    };

    let clear_filters_silent: Rc<dyn Fn()> = {
        let chips = chip_weaks.clone();
        let batching = Rc::clone(&batching_filters);
        let cat_dd = cat_dropdown.downgrade();
        Rc::new(move || {
            batching.set(true);
            for weak in &chips {
                if let Some(btn) = weak.upgrade()
                    && btn.is_active()
                {
                    btn.set_active(false);
                }
            }
            if let Some(dd) = cat_dd.upgrade() {
                dd.set_selected(0);
            }
            batching.set(false);
        })
    };

    // Slot enabling filtered-view "Reset Filters" buttons to trigger a single batched reset + render.
    type CallbackSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let reset_and_render_slot: CallbackSlot = Rc::new(RefCell::new(None));

    let render_explore: Rc<dyn Fn()> = {
        let ctx_weak = Rc::downgrade(ctx);
        let content_weak = content_box.downgrade();
        let clear_btn_weak = clear_filters_btn.downgrade();
        let filter_lbl_weak = filter_btn_label.downgrade();
        let active_tab_id = Rc::clone(&active_tab_id);
        let render_epoch = Rc::clone(&render_epoch);
        let filter_gen = Rc::clone(&filter_gen);
        let read_filters = Rc::clone(&read_filters);
        let reset_slot = Rc::clone(&reset_and_render_slot);

        Rc::new(move || {
            let (Some(ctx), Some(content_box)) = (ctx_weak.upgrade(), content_weak.upgrade())
            else {
                return;
            };

            let epoch = render_epoch.get().wrapping_add(1);
            render_epoch.set(epoch);

            let selection = read_filters();
            let active_n = selection.active_count();
            let any_filter = active_n > 0;
            if let Some(btn) = clear_btn_weak.upgrade() {
                btn.set_visible(any_filter);
            }
            if let Some(lbl) = filter_lbl_weak.upgrade() {
                if any_filter {
                    lbl.set_label(&format!("Filters ({active_n})"));
                } else {
                    lbl.set_label("Filters");
                }
            }

            if any_filter {
                let reset_cb = reset_slot.borrow().clone();
                render_filtered_results(
                    &ctx,
                    &content_box,
                    selection,
                    &filter_gen,
                    &render_epoch,
                    epoch,
                    reset_cb,
                );
            } else {
                // Invalidate any in-flight filtered query so stale results never overwrite curated view.
                filter_gen.set(filter_gen.get().wrapping_add(1));
                let tab_id = active_tab_id.borrow().clone();
                if tab_id == "categories" {
                    render_categories_grid(&ctx, &content_box);
                } else {
                    render_curated_tab(&ctx, &content_box, &tab_id, &render_epoch, epoch);
                }
            }
        })
    };

    let reset_and_render: Rc<dyn Fn()> = {
        let clear_silent = Rc::clone(&clear_filters_silent);
        let render_exp = Rc::clone(&render_explore);
        Rc::new(move || {
            clear_silent();
            render_exp();
        })
    };
    *reset_and_render_slot.borrow_mut() = Some(Rc::clone(&reset_and_render));

    // Reusable tab strip builder (used on Frame-0 AND live YAML hot-reloads; respects `audience`).
    let rebuilding_tabs = Rc::new(Cell::new(false));
    let rebuild_tab_bar: Rc<dyn Fn()> = {
        let ctx_weak = Rc::downgrade(ctx);
        let tab_bar_weak = tab_bar.downgrade();
        let active_tab_id = Rc::clone(&active_tab_id);
        let render_explore = Rc::clone(&render_explore);
        let read_filters = Rc::clone(&read_filters);
        let clear_silent = Rc::clone(&clear_filters_silent);
        let rebuilding_tabs = Rc::clone(&rebuilding_tabs);

        Rc::new(move || {
            let (Some(ctx), Some(tab_bar)) = (ctx_weak.upgrade(), tab_bar_weak.upgrade()) else {
                return;
            };
            rebuilding_tabs.set(true);
            clear_box(&tab_bar);

            let tabs = visible_curated_tabs(
                &ctx.curated_tabs.borrow(),
                ctx.is_power_mode(),
                host_is_fedora_family(&ctx),
            );
            let current = active_tab_id.borrow().clone();
            let selected_id = if current == "categories" || tabs.iter().any(|t| t.id == current) {
                current
            } else {
                let fallback = tabs
                    .first()
                    .map(|t| t.id.clone())
                    .unwrap_or_else(|| "featured".to_string());
                *active_tab_id.borrow_mut() = fallback.clone();
                fallback
            };

            let mut group_head: Option<gtk4::ToggleButton> = None;
            for tab in tabs {
                let tab_inner = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(6)
                    .build();
                tab_inner.append(&gtk4::Image::from_icon_name(normalize_curated_icon(
                    tab.icon.as_deref(),
                )));
                tab_inner.append(&gtk4::Label::new(Some(&tab.title)));

                let btn = gtk4::ToggleButton::builder()
                    .child(&tab_inner)
                    .css_classes(["boreal-tab-pill", "flat"])
                    .build();
                btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "Curated category: {}",
                    tab.title
                ))]);
                if let Some(ref head) = group_head {
                    btn.set_group(Some(head));
                } else {
                    group_head = Some(btn.clone());
                }
                if tab.id == selected_id {
                    btn.set_active(true);
                }

                // Selecting a different tab clears active filters and switches cleanly to that tab.
                {
                    let tid = tab.id.clone();
                    let active_tab_id = Rc::clone(&active_tab_id);
                    let render_explore = Rc::clone(&render_explore);
                    let clear_silent = Rc::clone(&clear_silent);
                    let rebuilding = Rc::clone(&rebuilding_tabs);
                    btn.connect_toggled(move |b| {
                        if rebuilding.get() {
                            return;
                        }
                        if b.is_active() {
                            *active_tab_id.borrow_mut() = tid.clone();
                            clear_silent();
                            render_explore();
                        }
                    });
                }

                // Clicking the already-selected tab while filters are active also exits filtered view!
                {
                    let tid = tab.id.clone();
                    let active_tab_id = Rc::clone(&active_tab_id);
                    let render_explore = Rc::clone(&render_explore);
                    let read_filters = Rc::clone(&read_filters);
                    let clear_silent = Rc::clone(&clear_silent);
                    let rebuilding = Rc::clone(&rebuilding_tabs);
                    btn.connect_clicked(move |b| {
                        if rebuilding.get() {
                            return;
                        }
                        if b.is_active() && read_filters().is_any_active() {
                            *active_tab_id.borrow_mut() = tid.clone();
                            clear_silent();
                            render_explore();
                        }
                    });
                }

                tab_bar.append(&btn);
            }

            // Synthetic "Categories" tab: real AppStream browse buckets, always last.
            {
                let tab_inner = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(6)
                    .build();
                tab_inner.append(&gtk4::Image::from_icon_name("boreal-grid-symbolic"));
                tab_inner.append(&gtk4::Label::new(Some("Categories")));

                let btn = gtk4::ToggleButton::builder()
                    .child(&tab_inner)
                    .css_classes(["boreal-tab-pill", "flat"])
                    .build();
                btn.update_property(&[gtk4::accessible::Property::Label("Browse by category")]);
                if let Some(ref head) = group_head {
                    btn.set_group(Some(head));
                }
                if selected_id == "categories" {
                    btn.set_active(true);
                }

                {
                    let active_tab_id = Rc::clone(&active_tab_id);
                    let render_explore = Rc::clone(&render_explore);
                    let clear_silent = Rc::clone(&clear_silent);
                    let rebuilding = Rc::clone(&rebuilding_tabs);
                    btn.connect_toggled(move |b| {
                        if rebuilding.get() {
                            return;
                        }
                        if b.is_active() {
                            *active_tab_id.borrow_mut() = "categories".to_string();
                            clear_silent();
                            render_explore();
                        }
                    });
                }

                // Clicking Categories again while inside a drilled-down category resets back to the grid.
                {
                    let active_tab_id = Rc::clone(&active_tab_id);
                    let render_explore = Rc::clone(&render_explore);
                    let read_filters = Rc::clone(&read_filters);
                    let clear_silent = Rc::clone(&clear_silent);
                    let rebuilding = Rc::clone(&rebuilding_tabs);
                    btn.connect_clicked(move |b| {
                        if rebuilding.get() {
                            return;
                        }
                        if b.is_active() && read_filters().is_any_active() {
                            *active_tab_id.borrow_mut() = "categories".to_string();
                            clear_silent();
                            render_explore();
                        }
                    });
                }

                tab_bar.append(&btn);
            }
            rebuilding_tabs.set(false);
        })
    };

    rebuild_tab_bar();

    // Wire filter chips (guarded by `batching_filters` so Reset triggers only ONE query)
    for chip in [
        &f_verified,
        &f_sandbox,
        &f_wayland,
        &f_foss,
        &f_zero_af,
        &f_cli,
        &f_flatpak,
        &f_rpm,
    ] {
        let render_explore = Rc::clone(&render_explore);
        let batching = Rc::clone(&batching_filters);
        chip.connect_toggled(move |_| {
            if batching.get() {
                return;
            }
            render_explore();
        });
    }

    {
        let render_explore = Rc::clone(&render_explore);
        let batching = Rc::clone(&batching_filters);
        cat_dropdown.connect_selected_notify(move |_| {
            if batching.get() {
                return;
            }
            render_explore();
        });
    }

    {
        let reset_fn = Rc::clone(&reset_and_render);
        clear_filters_btn.connect_clicked(move |_| reset_fn());
    }

    // Initial Frame-0 render (instant from home_cache — ZERO raster I/O!)
    render_explore();

    // Keyed hot-reload hook replaces any previous Explore closure cleanly on remount.
    {
        let rebuild_hook = Rc::clone(&rebuild_tab_bar);
        let render_hook = Rc::clone(&render_explore);
        ctx.register_reload_hook_keyed("explore", move || {
            rebuild_hook();
            render_hook();
        });
    }

    // Install zero-leak `gio::File::monitor_directory` live YAML watchers strictly AFTER Frame-1!
    {
        let ctx_w = Rc::clone(ctx);
        let tab_bar_weak = tab_bar.downgrade();
        let rebuild_weak = Rc::downgrade(&rebuild_tab_bar);
        let render_weak = Rc::downgrade(&render_explore);
        ctx.schedule_after_frame1(move || {
            install_curated_yaml_watchers(&ctx_w, tab_bar_weak, rebuild_weak, render_weak);
        });
    }

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

/// Attach GLib-native `gio::File::monitor_directory` inotify watchers to `data/curated.d/`
/// and `~/.config/boreal/curated.d/` so YAML edits refresh Explore tabs live without restarting.
/// Explicitly cancels old monitors before clearing and holds ONLY weak references to widgets/state.
fn install_curated_yaml_watchers(
    ctx: &Rc<AppContext>,
    tab_bar_weak: glib::WeakRef<gtk4::Box>,
    rebuild_weak: Weak<dyn Fn()>,
    render_weak: Weak<dyn Fn()>,
) {
    let mut monitors = ctx.curated_monitors.borrow_mut();
    for old in monitors.drain(..) {
        old.cancel();
    }

    let mut watch_dirs = curated_watch_dirs(&ctx.paths);
    let user_curated = ctx.paths.config_dir.join("curated.d");
    let watching_user_curated = user_curated.is_dir();
    // Watch the parent config dir (`paths.config_dir`) if `curated.d` does not exist yet
    // so creating `curated.d/` at runtime triggers a live reload and starts watching inside it.
    if !watching_user_curated
        && ctx.paths.config_dir.is_dir()
        && !watch_dirs.contains(&ctx.paths.config_dir)
    {
        watch_dirs.push(ctx.paths.config_dir.clone());
    }

    let pending_reload: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    for dir in watch_dirs {
        let gfile = gio::File::for_path(&dir);
        let Ok(monitor) =
            gfile.monitor_directory(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>)
        else {
            continue;
        };

        let ctx_weak = Rc::downgrade(ctx);
        let tab_bar_w = tab_bar_weak.clone();
        let rebuild_w = rebuild_weak.clone();
        let render_w = render_weak.clone();
        let debounce_slot = Rc::clone(&pending_reload);

        monitor.connect_changed(move |mon, file, other_file, event| {
            if tab_bar_w.upgrade().is_none() {
                mon.cancel();
                return;
            }
            if !is_relevant_curated_event(file, other_file, event) {
                return;
            }
            if let Some(old) = debounce_slot.borrow_mut().take() {
                old.remove();
            }
            let ctx_w = ctx_weak.clone();
            let tb_w = tab_bar_w.clone();
            let reb_w = rebuild_w.clone();
            let ren_w = render_w.clone();
            let slot = Rc::clone(&debounce_slot);
            let src_id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                *slot.borrow_mut() = None;
                let (Some(ctx), Some(_tb), Some(reb), Some(ren)) = (
                    ctx_w.upgrade(),
                    tb_w.upgrade(),
                    reb_w.upgrade(),
                    ren_w.upgrade(),
                ) else {
                    return;
                };

                let fresh = load_curated_tabs_for_paths(&ctx.paths);
                if fresh != *ctx.curated_tabs.borrow() {
                    *ctx.curated_tabs.borrow_mut() = fresh;
                    reb();
                    ren();
                    ctx.toast("Curated Explore tabs reloaded");
                }

                // If `curated.d` was just created under `config_dir`, re-arm directory monitors
                // so subsequent YAML edits inside the new `curated.d/` are watched immediately.
                if !watching_user_curated && ctx.paths.config_dir.join("curated.d").is_dir() {
                    install_curated_yaml_watchers(&ctx, tb_w, reb_w, ren_w);
                }
            });
            *debounce_slot.borrow_mut() = Some(src_id);
        });

        monitors.push(monitor);
    }
}

/// Filter `gio::FileMonitor` events down to `.yaml`/`.yml` file changes (or `curated.d` creation).
pub fn is_curated_yaml_path(path: &Path) -> bool {
    if path.file_name().and_then(|n| n.to_str()) == Some("curated.d") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.ends_with('~') {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
}

fn is_relevant_curated_event(
    file: &gio::File,
    other_file: Option<&gio::File>,
    event: gio::FileMonitorEvent,
) -> bool {
    let interesting_event = matches!(
        event,
        gio::FileMonitorEvent::Changed
            | gio::FileMonitorEvent::ChangesDoneHint
            | gio::FileMonitorEvent::Created
            | gio::FileMonitorEvent::Deleted
            | gio::FileMonitorEvent::MovedIn
            | gio::FileMonitorEvent::MovedOut
            | gio::FileMonitorEvent::Renamed
    );
    if !interesting_event {
        return false;
    }
    let primary_match = file.path().is_some_and(|p| is_curated_yaml_path(&p));
    let secondary_match = other_file
        .and_then(gio::File::path)
        .is_some_and(|p| is_curated_yaml_path(&p));
    primary_match || secondary_match
}

fn make_filter_chip(label: &str, a11y: &str) -> gtk4::ToggleButton {
    let btn = gtk4::ToggleButton::builder()
        .label(label)
        .css_classes(["boreal-filter-chip"])
        .build();
    btn.update_property(&[gtk4::accessible::Property::Label(a11y)]);
    btn
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn render_curated_tab(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    tab_id: &str,
    render_epoch: &Rc<Cell<u64>>,
    expected_epoch: u64,
) {
    clear_box(container);

    let featured_title = if host_is_fedora_family(ctx) {
        "Picked for Fedora"
    } else {
        "Picked for You"
    };
    let visible_tabs = visible_curated_tabs(
        &ctx.curated_tabs.borrow(),
        ctx.is_power_mode(),
        host_is_fedora_family(ctx),
    );
    let tab: Option<CuratedTab> = visible_tabs
        .iter()
        .find(|t| t.id == tab_id)
        .cloned()
        .or_else(|| visible_tabs.into_iter().next());

    let Some(tab) = tab else {
        return;
    };

    // Compact Horizontal Editorial Showcase Hero (fits Hero + 2 rows of 3-column cards above fold!)
    if let Some(ref hero) = tab.hero {
        let hero_card_meta = ctx
            .home_cards
            .borrow()
            .iter()
            .find(|c| c.canonical_id == hero.app_id)
            .cloned();

        let hero_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["boreal-hero"])
            .build();

        if let Some(ref hcard) = hero_card_meta {
            let icon_tile = build_app_icon_tile(
                ctx,
                hcard.icon_local_path.clone(),
                hcard.canonical_id.clone(),
                Some(hcard.primary_source.clone()),
                hcard.app_kind,
                &hcard.categories,
                60,
            );
            icon_tile.set_valign(gtk4::Align::Center);
            hero_row.append(&icon_tile);
        }

        let text_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();

        let eyebrow_txt = if tab.id == "featured" || tab.title.eq_ignore_ascii_case("featured") {
            "SPOTLIGHT".to_string()
        } else {
            tab.title.to_uppercase()
        };
        text_col.append(&jx_section_overline(&eyebrow_txt));

        let headline = gtk4::Label::builder()
            .label(&hero.headline)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-2"])
            .build();
        text_col.append(&headline);

        if !hero.tagline.is_empty() {
            let tag = gtk4::Label::builder()
                .label(&hero.tagline)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["jx-editorial"])
                .build();
            text_col.append(&tag);
        }

        if let Some(ref hcard) = hero_card_meta {
            let badges = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(6)
                .margin_top(4)
                .build();
            let (tier_txt, tier_css, _) = trust_tier_badge(hcard.trust_tier);
            badges.append(&build_pill(tier_txt, tier_css, None));
            let (src_txt, _) = primary_source_badge(&hcard.primary_source);
            badges.append(&build_pill(src_txt, "pill-muted", None));
            if hcard.installed {
                badges.append(&build_pill("Installed", "pill-safe", None));
            }
            text_col.append(&badges);
        }

        hero_row.append(&text_col);

        let open_btn = gtk4::Button::builder()
            .valign(gtk4::Align::Center)
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("boreal-launch-symbolic")
                    .label(
                        hero_card_meta
                            .as_ref()
                            .map(|c| format!("Open {}", c.display_name))
                            .unwrap_or_else(|| "Open Pick".to_string()),
                    )
                    .build(),
            )
            .css_classes(["suggested-action"])
            .build();
        open_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open featured pick {}",
            hero.app_id
        ))]);
        {
            let ctx = Rc::clone(ctx);
            let app_id = hero.app_id.clone();
            open_btn.connect_clicked(move |_| open_app_detail(&ctx, &app_id));
        }
        hero_row.append(&open_btn);
        container.append(&hero_row);
    }

    // Single unified empty-catalog onboarding state when local catalog DB isn't synced yet.
    if ctx.catalog.borrow().is_none() {
        let ctx_sync = Rc::clone(ctx);
        let sync_blurb = if host_is_fedora_family(ctx) {
            "Sync your local Fedora RPM, Flatpak, and CLI catalog to browse verified applications, sandbox ratings, and updates."
        } else {
            "Sync your local Flatpak and CLI catalog to browse verified applications, sandbox ratings, and updates."
        };
        let empty = jx_empty_state(
            "dev.boreal.Store",
            "Welcome to Boreal",
            sync_blurb,
            Some((
                "Sync Software Catalog",
                Box::new(move || ctx_sync.trigger_catalog_sync()),
            )),
        );
        container.append(&empty);
        return;
    }

    // Track rendered canonical IDs to avoid duplicating apps/sections (including Hero pick).
    let mut rendered_ids: HashSet<String> = HashSet::new();
    if let Some(ref hero) = tab.hero {
        rendered_ids.insert(hero.app_id.clone());
    }
    let cached_home_cards = ctx.home_cards.borrow().clone();
    let mut overline_shown = false;

    // Frame-0 `home_cache` section when viewing Featured tab & pre-populated cards exist.
    if tab.id == "featured" && !cached_home_cards.is_empty() {
        if !ctx.is_frame1_painted() {
            // Paint the above-the-fold 3-column grid immediately on Frame-0 (zero extra SQLite lookups!)
            let mut initial_cards = Vec::with_capacity(6);
            for card in &cached_home_cards {
                if initial_cards.len() >= 6 {
                    break;
                }
                if rendered_ids.insert(card.canonical_id.clone()) {
                    initial_cards.push(card.clone());
                }
            }
            let flow = append_cards_section(
                ctx,
                container,
                Some("FEATURED"),
                featured_title,
                "",
                None,
                &initial_cards,
            );
            overline_shown = true;

            // Defer remaining home_cache cards and below-the-fold YAML sections (plus SQLite lookups)
            // strictly until AFTER Frame-1 paint so cold start stays fast & low RSS.
            let ctx_post = Rc::clone(ctx);
            let container_weak = container.downgrade();
            let flow_weak = flow.downgrade();
            let sections = tab.sections.clone();
            let epoch_cell = Rc::clone(render_epoch);
            ctx.schedule_after_frame1(move || {
                let Some(container) = container_weak.upgrade() else {
                    return;
                };
                if epoch_cell.get() != expected_epoch {
                    return;
                }
                let cached = ctx_post.home_cards.borrow().clone();
                if let Some(flow) = flow_weak.upgrade() {
                    for card in &cached {
                        if rendered_ids.insert(card.canonical_id.clone()) {
                            let ctx_click = Rc::clone(&ctx_post);
                            let btn = build_home_card(&ctx_post, card, move |canonical_id| {
                                open_app_detail(&ctx_click, &canonical_id);
                            });
                            flow.insert(&btn, -1);
                        }
                    }
                }
                render_yaml_sections(
                    &ctx_post,
                    &container,
                    &sections,
                    &cached,
                    &mut rendered_ids,
                    overline_shown,
                );
                ctx_post.schedule_deferred_icon_decode();
            });
            return;
        }

        let mut unique_cached = Vec::with_capacity(cached_home_cards.len());
        for card in &cached_home_cards {
            if rendered_ids.insert(card.canonical_id.clone()) {
                unique_cached.push(card.clone());
            }
        }
        if !unique_cached.is_empty() {
            append_cards_section(
                ctx,
                container,
                Some("FEATURED"),
                featured_title,
                "",
                None,
                &unique_cached,
            );
            overline_shown = true;
        }
    }

    let yaml_sections_rendered = render_yaml_sections(
        ctx,
        container,
        &tab.sections,
        &cached_home_cards,
        &mut rendered_ids,
        overline_shown,
    );

    if rendered_ids.is_empty() && yaml_sections_rendered == 0 {
        let ctx_sync = Rc::clone(ctx);
        let empty = jx_empty_state(
            "boreal-filter-symbolic",
            "Nothing Indexed Here Yet",
            "Sync the software catalog to populate repository metadata for this tab.",
            Some((
                "Sync Software Catalog",
                Box::new(move || ctx_sync.trigger_catalog_sync()),
            )),
        );
        container.append(&empty);
    }
}

fn app_record_to_home_card(app: boreal_core::AppRecord) -> HomeCardDto {
    let sources = source_mask_labels(app.source_mask);
    let primary = sources
        .first()
        .copied()
        .unwrap_or("Local Package")
        .to_string();
    HomeCardDto {
        app_id: app.app_id,
        canonical_id: app.canonical_id,
        app_kind: app.app_kind,
        display_name: app.display_name,
        summary: app.summary,
        icon_local_path: app.icon_local_path,
        icon_remote_url: app.icon_remote_url,
        accent_color_hex: app.accent_color_hex,
        trust_tier: app.trust_tier,
        is_verified: app.is_verified,
        is_foss: app.is_foss,
        primary_source: primary,
        source_count: sources.len().max(1),
        installed: app.installed_mask != 0,
        categories: app.categories.clone(),
    }
}

fn render_yaml_sections(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    sections: &[CuratedSection],
    cached_home_cards: &[HomeCardDto],
    rendered_ids: &mut HashSet<String>,
    mut overline_shown: bool,
) -> usize {
    let cached_by_id: HashMap<&str, &HomeCardDto> = cached_home_cards
        .iter()
        .map(|c| (c.canonical_id.as_str(), c))
        .collect();

    let mut sections_rendered = 0usize;

    for section in sections {
        let mut cards = Vec::new();
        {
            let cat_ref = ctx.catalog.borrow();
            let Some(db) = cat_ref.as_ref() else {
                // Honest metadata contract: never fabricate Tier 1 / Flathub cards without CatalogDb.
                continue;
            };

            for app_id in &section.apps {
                if rendered_ids.contains(app_id.as_str()) {
                    continue;
                }
                if let Some(cached) = cached_by_id.get(app_id.as_str()) {
                    if rendered_ids.insert(cached.canonical_id.clone()) {
                        cards.push((*cached).clone());
                    }
                    continue;
                }
                if let Ok(Some(app)) = db.get_app_by_canonical_id(app_id)
                    && rendered_ids.insert(app.canonical_id.clone())
                {
                    cards.push(app_record_to_home_card(app));
                }
            }

            // Resolve curated CLI starter stack items strictly against CatalogDb for honest badges.
            if !section.cli_tools.is_empty() {
                let overlay = ctx.cli_overlay();
                for cli_name in &section.cli_tools {
                    let rpm_name = overlay
                        .iter()
                        .find(|e| e.rpm == *cli_name || e.name == *cli_name)
                        .map(|e| e.rpm.as_str())
                        .unwrap_or(cli_name.as_str());
                    let cli_canonical = format!("cli:{rpm_name}");
                    if rendered_ids.contains(&cli_canonical) || rendered_ids.contains(rpm_name) {
                        continue;
                    }
                    let app_opt = db
                        .get_app_by_canonical_id(rpm_name)
                        .ok()
                        .flatten()
                        .or_else(|| db.get_app_by_canonical_id(&cli_canonical).ok().flatten());
                    if let Some(app) = app_opt
                        && rendered_ids.insert(app.canonical_id.clone())
                    {
                        cards.push(app_record_to_home_card(app));
                    }
                }
            }

            // Curated official vendor downloads (ChatGPT, Google Antigravity, ...).
            if !section.vendor_apps.is_empty() {
                let vendor_apps = ctx.vendor_apps();
                for vendor_id in &section.vendor_apps {
                    if rendered_ids.contains(vendor_id.as_str()) {
                        continue;
                    }
                    if let Some(app) = vendor_apps
                        .iter()
                        .find(|v| v.id.eq_ignore_ascii_case(vendor_id))
                        && rendered_ids.insert(app.id.clone())
                    {
                        cards.push(crate::views::vendor_apps::vendor_home_card(app));
                    }
                }
            }
        }

        if !cards.is_empty() {
            let overline = if !overline_shown {
                overline_shown = true;
                Some("CURATED")
            } else {
                None
            };
            append_cards_section(
                ctx,
                container,
                overline,
                &section.title,
                &section.subtitle,
                section.badge.as_deref(),
                &cards,
            );
            sections_rendered += 1;
        }
    }

    sections_rendered
}

fn append_cards_section(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    overline: Option<&str>,
    title: &str,
    subtitle: &str,
    badge: Option<&str>,
    cards: &[HomeCardDto],
) -> gtk4::FlowBox {
    let section_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();

    if let Some(eyebrow) = overline {
        section_box.append(&jx_section_overline(eyebrow));
    }

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();

    title_col.append(
        &gtk4::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build(),
    );
    if !subtitle.is_empty() {
        title_col.append(
            &gtk4::Label::builder()
                .label(subtitle)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }
    hdr.append(&title_col);

    if let Some(b) = badge {
        hdr.append(&build_pill(b, "pill-accent", None));
    }
    section_box.append(&hdr);

    let flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(10)
        .row_spacing(10)
        .homogeneous(true)
        .max_children_per_line(3)
        .min_children_per_line(1)
        .build();

    for card in cards {
        let ctx_click = Rc::clone(ctx);
        let btn = build_home_card(ctx, card, move |canonical_id| {
            open_app_detail(&ctx_click, &canonical_id);
        });
        flow.insert(&btn, -1);
    }

    section_box.append(&flow);
    container.append(&section_box);
    flow
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CategorySort {
    Popular,
    NameAsc,
    InstalledFirst,
}

fn category_copy(bucket_id: &str) -> (&'static str, &'static str) {
    match bucket_id {
        "games" => ("Action, indie, board games & emulators", "cat-tone-coral"),
        "development" => ("IDEs, compilers, containers & databases", "cat-tone-sky"),
        "graphics" => ("3D, vector art, painting & RAW photo", "cat-tone-mint"),
        "audio-video" => ("DAWs, video editing, players & capture", "cat-tone-coral"),
        "office" => ("Writing, spreadsheets, PDFs & notes", "cat-tone-slate"),
        "network" => ("Browsers, mail, Matrix, SSH & transfers", "cat-tone-sky"),
        "system" => (
            "Terminals, monitors, disks & virtualization",
            "cat-tone-slate",
        ),
        "science" => ("Plotting, CAD, math & simulations", "cat-tone-sky"),
        "education" => ("Languages, music & reference tools", "cat-tone-mint"),
        "fonts" => ("Typefaces, UI families & monospace fonts", "cat-tone-amber"),
        "addons" => ("Extensions, codecs & application plugins", "cat-tone-mint"),
        _ => ("Indexed Fedora and Flathub software", "cat-tone-slate"),
    }
}

fn format_count(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::with_capacity(s.len() + 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 {
        out.push('-');
    }
    out.chars().rev().collect()
}

fn build_filtered_header(
    category_id: Option<&str>,
    count: Option<usize>,
    on_reset: &Option<Rc<dyn Fn()>>,
    title: Option<&str>,
    sort_dropdown: Option<&gtk4::DropDown>,
) -> gtk4::Box {
    if let Some(cat_id) = category_id {
        let (desc, _) = category_copy(cat_id);
        let banner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["boreal-cat-banner"])
            .build();

        let artwork = build_category_artwork_image(cat_id, 52);
        banner.append(&artwork);

        let text_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();

        let top_meta = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        top_meta.append(&jx_section_overline("CATEGORY"));
        if let Some(n) = count {
            let pill_text = if n == 1 {
                "1 app".to_string()
            } else {
                format!("{} apps", format_count(n as i64))
            };
            top_meta.append(&build_pill(&pill_text, "pill-accent", None));
        }
        text_col.append(&top_meta);

        let title_lbl = gtk4::Label::builder()
            .label(title.unwrap_or("Category"))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-2"])
            .build();
        text_col.append(&title_lbl);

        text_col.append(
            &gtk4::Label::builder()
                .label(desc)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["jx-editorial"])
                .build(),
        );
        banner.append(&text_col);

        let controls = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk4::Align::Center)
            .build();
        if let Some(dd) = sort_dropdown {
            controls.append(dd);
        }
        if let Some(reset_cb) = on_reset {
            let back_inner = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(6)
                .build();
            back_inner.append(&gtk4::Image::from_icon_name("boreal-back-symbolic"));
            back_inner.append(&gtk4::Label::new(Some("All Categories")));
            let back_btn = gtk4::Button::builder()
                .child(&back_inner)
                .valign(gtk4::Align::Center)
                .css_classes(["jx-btn-secondary"])
                .tooltip_text("Return to categories overview")
                .build();
            back_btn.update_property(&[gtk4::accessible::Property::Label(
                "Return to categories overview",
            )]);
            let cb = Rc::clone(reset_cb);
            back_btn.connect_clicked(move |_| cb());
            controls.append(&back_btn);
        }
        banner.append(&controls);
        return banner;
    }

    let header_wrap = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();

    header_wrap.append(&jx_section_overline("FILTERED CATALOG"));

    let hdr_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    if let Some(reset_cb) = on_reset {
        let back_inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();
        back_inner.append(&gtk4::Image::from_icon_name("boreal-back-symbolic"));
        back_inner.append(&gtk4::Label::new(Some("Back")));
        let back_btn = gtk4::Button::builder()
            .child(&back_inner)
            .valign(gtk4::Align::Center)
            .css_classes(["jx-btn-secondary"])
            .tooltip_text("Clear filters")
            .build();
        back_btn.update_property(&[gtk4::accessible::Property::Label("Clear filters")]);
        let cb = Rc::clone(reset_cb);
        back_btn.connect_clicked(move |_| cb());
        hdr_row.append(&back_btn);
    }

    let title_lbl = gtk4::Label::builder()
        .label(title.unwrap_or("Filtered Catalog"))
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["title-2"])
        .build();
    hdr_row.append(&title_lbl);

    if let Some(n) = count {
        let pill_text = if n == 1 {
            "1 result".to_string()
        } else {
            format!("{} results", format_count(n as i64))
        };
        hdr_row.append(&build_pill(&pill_text, "pill-accent", None));
    }

    if let Some(dd) = sort_dropdown {
        hdr_row.append(dd);
    }

    if let Some(reset_cb) = on_reset {
        let reset_btn = gtk4::Button::builder()
            .label("Reset Filters")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        reset_btn.update_property(&[gtk4::accessible::Property::Label(
            "Clear all catalog filters and return",
        )]);
        let cb = Rc::clone(reset_cb);
        reset_btn.connect_clicked(move |_| cb());
        hdr_row.append(&reset_btn);
    }

    header_wrap.append(&hdr_row);
    header_wrap
}

fn render_filtered_results(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    selection: ExploreFilterSelection,
    filter_gen: &Rc<Cell<u64>>,
    render_epoch: &Rc<Cell<u64>>,
    expected_epoch: u64,
    on_reset: Option<Rc<dyn Fn()>>,
) {
    let cat_id_opt = selection
        .search_filters
        .category
        .as_deref()
        .and_then(boreal_core::bucket_for_category)
        .map(|b| (b.id.to_string(), b.label.to_string()));
    let cat_id_ref = cat_id_opt.as_ref().map(|(id, _)| id.as_str());
    let header_title = cat_id_opt.as_ref().map(|(_, lbl)| lbl.as_str());

    clear_box(container);
    container.append(&build_filtered_header(
        cat_id_ref,
        None,
        &on_reset,
        header_title,
        None,
    ));

    let loading_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Center)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    let spinner = gtk4::Spinner::builder()
        .spinning(true)
        .width_request(20)
        .height_request(20)
        .build();
    let loading_lbl = gtk4::Label::builder()
        .label("Loading catalog…")
        .xalign(0.0)
        .css_classes(["jx-editorial"])
        .build();
    loading_row.append(&spinner);
    loading_row.append(&loading_lbl);
    container.append(&loading_row);

    // Use Explore-local generation counter instead of `ctx.search_debounce`.
    let gen_id = filter_gen.get().wrapping_add(1);
    filter_gen.set(gen_id);

    let flatpak_only = selection.flatpak_only;
    let rpm_only = selection.rpm_only;
    let rx = ctx
        .search_client()
        .query(gen_id, String::new(), selection.search_filters);

    let container_weak = container.downgrade();
    let ctx_weak = Rc::downgrade(ctx);
    let filter_gen_c = Rc::clone(filter_gen);
    let epoch_c = Rc::clone(render_epoch);

    glib::MainContext::default().spawn_local(async move {
        let Ok((resp_gen, result)) = rx.await else {
            return;
        };
        let (Some(container), Some(ctx)) = (container_weak.upgrade(), ctx_weak.upgrade()) else {
            return;
        };
        if filter_gen_c.get() != resp_gen || epoch_c.get() != expected_epoch {
            return;
        }
        clear_box(&container);
        let cat_id_ref = cat_id_opt.as_ref().map(|(id, _)| id.as_str());
        let header_title = cat_id_opt.as_ref().map(|(_, lbl)| lbl.as_str());

        match result {
            Ok(mut hits) => {
                apply_source_mask_filters(&mut hits, flatpak_only, rpm_only, usize::MAX);
                let total = hits.len();

                let sort_model = gtk4::StringList::new(&["Popular", "Name A–Z", "Installed First"]);
                let sort_dd = gtk4::DropDown::builder()
                    .model(&sort_model)
                    .selected(0)
                    .valign(gtk4::Align::Center)
                    .tooltip_text("Sort applications")
                    .build();
                sort_dd.update_property(&[gtk4::accessible::Property::Label("Sort applications")]);

                container.append(&build_filtered_header(
                    cat_id_ref,
                    Some(total),
                    &on_reset,
                    header_title,
                    (!hits.is_empty()).then_some(&sort_dd),
                ));

                if !hits.is_empty() {
                    const PAGE_SIZE: usize = 60;
                    let base_hits: Rc<Vec<SearchHit>> = Rc::new(hits);
                    let list_area = gtk4::Box::builder()
                        .orientation(gtk4::Orientation::Vertical)
                        .spacing(12)
                        .build();
                    container.append(&list_area);

                    let render_sorted: Rc<dyn Fn(CategorySort)> = {
                        let ctx_w = Rc::clone(&ctx);
                        let area_w = list_area.downgrade();
                        let hits_orig = Rc::clone(&base_hits);
                        Rc::new(move |sort_mode: CategorySort| {
                            let Some(area) = area_w.upgrade() else {
                                return;
                            };
                            clear_box(&area);

                            let mut sorted = (*hits_orig).clone();
                            match sort_mode {
                                CategorySort::Popular => {}
                                CategorySort::NameAsc => sorted.sort_by(|a, b| {
                                    a.display_name
                                        .to_ascii_lowercase()
                                        .cmp(&b.display_name.to_ascii_lowercase())
                                }),
                                CategorySort::InstalledFirst => sorted.sort_by(|a, b| {
                                    (b.installed_mask != 0).cmp(&(a.installed_mask != 0))
                                }),
                            }
                            let sorted_rc = Rc::new(sorted);

                            let flow = gtk4::FlowBox::builder()
                                .selection_mode(gtk4::SelectionMode::None)
                                .column_spacing(10)
                                .row_spacing(10)
                                .homogeneous(true)
                                .max_children_per_line(3)
                                .min_children_per_line(1)
                                .build();

                            let shown = Rc::new(Cell::new(0usize));
                            #[allow(clippy::type_complexity)]
                            let append_page: Rc<dyn Fn(&gtk4::FlowBox, usize) -> usize> = Rc::new({
                                let ctx_w2 = Rc::clone(&ctx_w);
                                let hits_c = Rc::clone(&sorted_rc);
                                let shown_c = Rc::clone(&shown);
                                move |flow: &gtk4::FlowBox, from: usize| -> usize {
                                    let mut added = 0usize;
                                    for hit in hits_c.iter().skip(from).take(PAGE_SIZE) {
                                        let ctx_c = Rc::clone(&ctx_w2);
                                        let card = build_search_hit_card(&ctx_w2, hit, move |id| {
                                            open_app_detail(&ctx_c, &id);
                                        });
                                        flow.insert(&card, -1);
                                        added += 1;
                                    }
                                    shown_c.set(from + added);
                                    added
                                }
                            });
                            append_page(&flow, 0);
                            area.append(&flow);

                            if total > PAGE_SIZE {
                                let remaining_lbl = gtk4::Label::new(Some(&format!(
                                    "Showing {} of {}",
                                    shown.get(),
                                    format_count(total as i64)
                                )));
                                remaining_lbl.add_css_class("dim-label");
                                remaining_lbl.add_css_class("caption");
                                remaining_lbl.set_halign(gtk4::Align::Center);

                                let more_btn = gtk4::Button::builder()
                                    .label(format!("Show more ({})", total - shown.get()))
                                    .halign(gtk4::Align::Center)
                                    .css_classes(["jx-btn-secondary"])
                                    .build();
                                let flow_w = flow.downgrade();
                                let shown_c = Rc::clone(&shown);
                                let append_c = Rc::clone(&append_page);
                                let lbl_w = remaining_lbl.downgrade();
                                let hits_len = total;
                                more_btn.connect_clicked(move |btn| {
                                    let Some(f) = flow_w.upgrade() else { return };
                                    let from = shown_c.get();
                                    let added = append_c(&f, from);
                                    if let Some(lbl) = lbl_w.upgrade() {
                                        lbl.set_label(&format!(
                                            "Showing {} of {}",
                                            from + added,
                                            format_count(hits_len as i64)
                                        ));
                                    }
                                    btn.set_label(&format!(
                                        "Show more ({})",
                                        hits_len.saturating_sub(from + added)
                                    ));
                                    if from + added >= hits_len {
                                        btn.set_sensitive(false);
                                        btn.set_label("All shown");
                                    }
                                });
                                area.append(&remaining_lbl);
                                area.append(&more_btn);
                            }
                        })
                    };

                    render_sorted(CategorySort::Popular);
                    let render_cb = Rc::clone(&render_sorted);
                    sort_dd.connect_selected_notify(move |dd| {
                        let mode = match dd.selected() {
                            1 => CategorySort::NameAsc,
                            2 => CategorySort::InstalledFirst,
                            _ => CategorySort::Popular,
                        };
                        render_cb(mode);
                    });
                } else if ctx.catalog.borrow().is_none() {
                    let ctx_sync = Rc::clone(&ctx);
                    let empty = jx_empty_state(
                        "dev.boreal.Store",
                        "Catalog Not Synced",
                        "Sync your local Fedora RPM, Flatpak, and CLI catalog to browse filtered applications.",
                        Some((
                            "Sync Software Catalog",
                            Box::new(move || ctx_sync.trigger_catalog_sync()),
                        )),
                    );
                    container.append(&empty);
                } else {
                    let action = on_reset.as_ref().map(|cb| {
                        let cb_c = Rc::clone(cb);
                        (
                            "Reset Filters",
                            Box::new(move || cb_c()) as Box<dyn Fn()>,
                        )
                    });
                    let empty = jx_empty_state(
                        "boreal-search-symbolic",
                        "No Matching Applications",
                        "Try clearing one or more filters to widen your view.",
                        action,
                    );
                    container.append(&empty);
                }
            }
            Err(err) => {
                container.append(&build_filtered_header(
                    cat_id_ref,
                    None,
                    &on_reset,
                    header_title,
                    None,
                ));
                container.append(&jx_alert(
                    "danger",
                    "boreal-danger-symbolic",
                    "Filter Query Failed",
                    Some(&err),
                ));
            }
        }
    });
}

/// Build a showcase Bento card for one category bucket with custom vector artwork
/// and live preview app icons.
fn build_category_showcase_card(
    ctx: &Rc<AppContext>,
    cat: &CategoryShowcase,
    wide_layout: bool,
) -> gtk4::Button {
    let (subtitle, tone_css) = category_copy(&cat.id);

    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["cat-showcase-card", tone_css])
        .build();

    let top_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(if wide_layout { 12 } else { 10 })
        .build();

    let art_size = if wide_layout { 52 } else { 40 };
    let artwork = build_category_artwork_image(&cat.id, art_size);
    top_row.append(&artwork);

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let title_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    let title_lbl = gtk4::Label::builder()
        .label(&cat.label)
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["heading"])
        .build();
    apply_safe_ellipsize(&title_lbl, if wide_layout { 24 } else { 12 });
    title_bar.append(&title_lbl);

    let count_pill = gtk4::Label::builder()
        .label(format_count(cat.count))
        .valign(gtk4::Align::Center)
        .css_classes(["cat-count-pill"])
        .build();
    title_bar.append(&count_pill);
    title_col.append(&title_bar);

    let sub_lbl = gtk4::Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    apply_safe_ellipsize(&sub_lbl, if wide_layout { 36 } else { 20 });
    title_col.append(&sub_lbl);

    top_row.append(&title_col);
    card.append(&top_row);

    // Bottom preview band: real AppStream icons + popular app names (or font specimen for Fonts)
    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(if wide_layout { 8 } else { 6 })
        .valign(gtk4::Align::Center)
        .css_classes(["cat-preview-strip"])
        .build();

    if cat.id == "fonts" {
        let specimen = gtk4::Label::builder()
            .label("Aa Bb Gg")
            .css_classes(["cat-font-specimen"])
            .build();
        footer.append(&specimen);
        let note = gtk4::Label::builder()
            .label("Variable, sans, serif & coding families")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "dim-label"])
            .build();
        apply_safe_ellipsize(&note, 34);
        footer.append(&note);
    } else if !cat.previews.is_empty() {
        let icons_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(if wide_layout { 6 } else { 5 })
            .valign(gtk4::Align::Center)
            .build();
        let max_icons = if wide_layout { 4 } else { 3 };
        let empty_cats: [String; 0] = [];
        for prev in cat.previews.iter().take(max_icons) {
            let mini_tile = build_app_icon_tile(
                ctx,
                prev.icon_local_path.clone(),
                prev.canonical_id.clone(),
                None,
                prev.app_kind,
                &empty_cats,
                24,
            );
            icons_box.append(&mini_tile);
        }
        footer.append(&icons_box);

        let name_limit = if wide_layout { 3 } else { 2 };
        let names: String = cat
            .previews
            .iter()
            .take(name_limit)
            .map(|p| p.display_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let names_lbl = gtk4::Label::builder()
            .label(&names)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "dim-label"])
            .build();
        apply_safe_ellipsize(&names_lbl, if wide_layout { 30 } else { 12 });
        footer.append(&names_lbl);
    } else {
        let spacer = gtk4::Box::builder().hexpand(true).build();
        footer.append(&spacer);
    }

    footer.append(
        &gtk4::Image::builder()
            .icon_name("boreal-chevron-right-symbolic")
            .css_classes(["dim-label"])
            .build(),
    );
    card.append(&footer);

    let btn = gtk4::Button::builder()
        .child(&card)
        .css_classes(["boreal-card-button"])
        .hexpand(true)
        .vexpand(true)
        .tooltip_text(format!(
            "Browse {} ({})",
            cat.label,
            format_count(cat.count)
        ))
        .build();
    btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Browse category {} ({} items)",
        cat.label, cat.count
    ))]);

    let ctx_c = Rc::clone(ctx);
    let bucket_id = cat.id.clone();
    btn.connect_clicked(move |_| {
        open_category_filter(&ctx_c, &bucket_id);
    });
    btn
}

/// Render the Categories browse layout: balanced 3x2 flagship showcase, 3x1 system &
/// knowledge band, and 2x1 type & extensions strip (zero hanging orphan cells).
fn render_categories_grid(ctx: &Rc<AppContext>, container: &gtk4::Box) {
    clear_box(container);

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("SOFTWARE CATALOG"));
    title_col.append(
        &gtk4::Label::builder()
            .label("Browse Categories")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Desktop applications, creative suites, fonts, and extensions from Fedora and Flathub.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["jx-editorial"])
            .build(),
    );
    hdr.append(&title_col);

    let catalog_ref = ctx.catalog.borrow();
    let Some(db) = catalog_ref.as_ref() else {
        container.append(&hdr);
        let ctx_sync = Rc::clone(ctx);
        container.append(&jx_empty_state(
            "dev.boreal.Store",
            "Catalog Not Synced",
            "Sync your local Fedora RPM, Flatpak, and CLI catalog to browse by category.",
            Some((
                "Sync Software Catalog",
                Box::new(move || ctx_sync.trigger_catalog_sync()),
            )),
        ));
        return;
    };

    let include_libraries = ctx.ui_settings.borrow().search_include_libraries;
    let showcases = db
        .list_category_showcases(include_libraries)
        .unwrap_or_default();
    if showcases.is_empty() {
        container.append(&hdr);
        container.append(&jx_empty_state(
            "boreal-grid-symbolic",
            "No Categories Indexed",
            "Sync the software catalog to index categories from repository metadata.",
            None,
        ));
        return;
    }

    let total_categorized: i64 = showcases.iter().map(|c| c.count).sum();
    hdr.append(&build_pill(
        &format!(
            "{} categories · {} entries",
            showcases.len(),
            format_count(total_categorized)
        ),
        "pill-muted",
        None,
    ));
    container.append(&hdr);

    let popular_ids = [
        "games",
        "development",
        "graphics",
        "audio-video",
        "office",
        "network",
    ];
    let knowledge_ids = ["system", "science", "education"];
    let extras_ids = ["fonts", "addons"];

    let by_id: HashMap<&str, &CategoryShowcase> =
        showcases.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut popular = Vec::new();
    for id in popular_ids {
        if let Some(c) = by_id.get(id) {
            popular.push(*c);
        }
    }
    let mut knowledge = Vec::new();
    for id in knowledge_ids {
        if let Some(c) = by_id.get(id) {
            knowledge.push(*c);
        }
    }
    let mut extras = Vec::new();
    for id in extras_ids {
        if let Some(c) = by_id.get(id) {
            extras.push(*c);
        }
    }

    // Standard full catalog -> three balanced bands (2x3, 3x1, 2x1). Partial test catalogs
    // fall back cleanly to one balanced 2-column flow.
    if popular.len() >= 4 {
        let sec_pop = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        sec_pop.append(&jx_section_overline("POPULAR CATEGORIES"));
        let pop_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(10)
            .row_spacing(10)
            .homogeneous(true)
            .max_children_per_line(2)
            .min_children_per_line(1)
            .build();
        for cat in popular {
            pop_flow.insert(&build_category_showcase_card(ctx, cat, true), -1);
        }
        sec_pop.append(&pop_flow);
        container.append(&sec_pop);

        if !knowledge.is_empty() {
            let sec_kn = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(10)
                .build();
            sec_kn.append(&jx_section_overline("SYSTEM & KNOWLEDGE"));
            let cols = (knowledge.len() as u32).clamp(1, 3);
            let kn_flow = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .column_spacing(10)
                .row_spacing(10)
                .homogeneous(true)
                .max_children_per_line(cols)
                .min_children_per_line(1)
                .build();
            for cat in knowledge {
                kn_flow.insert(&build_category_showcase_card(ctx, cat, false), -1);
            }
            sec_kn.append(&kn_flow);
            container.append(&sec_kn);
        }

        if !extras.is_empty() {
            let sec_ex = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(10)
                .build();
            sec_ex.append(&jx_section_overline("TYPE & EXTENSIONS"));
            let cols = (extras.len() as u32).clamp(1, 2);
            let ex_flow = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .column_spacing(10)
                .row_spacing(10)
                .homogeneous(true)
                .max_children_per_line(cols)
                .min_children_per_line(1)
                .build();
            for cat in extras {
                ex_flow.insert(&build_category_showcase_card(ctx, cat, true), -1);
            }
            sec_ex.append(&ex_flow);
            container.append(&sec_ex);
        }
    } else {
        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(10)
            .row_spacing(10)
            .homogeneous(true)
            .max_children_per_line(2)
            .min_children_per_line(1)
            .build();
        for cat in &showcases {
            flow.insert(&build_category_showcase_card(ctx, cat, true), -1);
        }
        container.append(&flow);
    }
}

/// Drive the Explore page into filtered mode for one category bucket via the
/// Filters-bar dropdown (single source of truth, so Back/Reset returns cleanly).
fn open_category_filter(ctx: &Rc<AppContext>, bucket_id: &str) {
    let Some(idx) = CATEGORY_BUCKETS.iter().position(|b| b.id == bucket_id) else {
        return;
    };
    ctx.set_explore_category_selection(idx as u32 + 1);
}

/// Build a dedicated Search Results page pushed/updated on `NavigationView` during live search.
pub fn build_search_results_page(
    ctx: &Rc<AppContext>,
    query: &str,
    result: Result<&[SearchHit], &str>,
) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    outer.append(&jx_section_overline("SEARCH"));

    let vendor_matches = crate::views::vendor_apps::matching_vendor_apps(&ctx.vendor_apps(), query);

    let hdr_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    let hdr = gtk4::Label::builder()
        .label(format!("Search results for \"{query}\""))
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["title-2"])
        .build();
    hdr_row.append(&hdr);

    if let Ok(hits) = result {
        let total = hits.len() + vendor_matches.len();
        let count_txt = if total == 1 {
            "1 match".to_string()
        } else {
            format!("{total} matches")
        };
        hdr_row.append(&build_pill(&count_txt, "pill-accent", None));
    }
    outer.append(&hdr_row);

    match result {
        Err(err) => {
            outer.append(&jx_alert(
                "danger",
                "boreal-danger-symbolic",
                "Search Query Failed",
                Some(err),
            ));
        }
        Ok(hits) if hits.is_empty() && vendor_matches.is_empty() => {
            if ctx.catalog.borrow().is_none() {
                let ctx_sync = Rc::clone(ctx);
                outer.append(&jx_empty_state(
                    "dev.boreal.Store",
                    "Catalog Not Synced",
                    "Sync your local Fedora RPM, Flatpak, and CLI catalog before searching.",
                    Some((
                        "Sync Software Catalog",
                        Box::new(move || ctx_sync.trigger_catalog_sync()),
                    )),
                ));
            } else {
                outer.append(&jx_empty_state(
                    "boreal-search-symbolic",
                    "No Results Found",
                    "Try operators like bin:rg, rpm:ripgrep, flatpak:firefox, verified:yes, or adjust your query.",
                    None,
                ));
            }
        }
        Ok(hits) => {
            let flow = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .column_spacing(10)
                .row_spacing(10)
                .homogeneous(true)
                .max_children_per_line(3)
                .min_children_per_line(1)
                .build();

            for hit in hits {
                let ctx_c = Rc::clone(ctx);
                let card = build_search_hit_card(ctx, hit, move |id| {
                    open_app_detail(&ctx_c, &id);
                });
                flow.insert(&card, -1);
            }
            for vendor in &vendor_matches {
                flow.insert(
                    &crate::views::vendor_apps::build_vendor_search_card(ctx, vendor),
                    -1,
                );
            }
            outer.append(&flow);
        }
    }

    let clamp = adw::Clamp::builder()
        .maximum_size(1280)
        .child(&outer)
        .build();

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::{AppKind, TrustTier};

    fn dummy_tab(id: &str, audience: &str) -> CuratedTab {
        CuratedTab {
            schema_version: 1,
            id: id.to_string(),
            title: id.to_string(),
            subtitle: String::new(),
            icon: None,
            order: 10,
            audience: audience.to_string(),
            hero: None,
            sections: Vec::new(),
        }
    }

    fn dummy_hit(id: &str, source_mask: i64) -> SearchHit {
        SearchHit {
            app_id: 1,
            canonical_id: id.to_string(),
            app_kind: AppKind::Desktop,
            display_name: id.to_string(),
            summary: String::new(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            is_foss: true,
            source_mask,
            installed_mask: 0,
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            matched_binary: None,
            categories: Vec::new(),
            score: 1.0,
        }
    }

    #[test]
    fn curated_yaml_path_filter_accepts_yaml_and_ignores_temp_files() {
        assert!(is_curated_yaml_path(Path::new(
            "/tmp/curated.d/10-gaming.yaml"
        )));
        assert!(is_curated_yaml_path(Path::new("/tmp/curated.d/custom.YML")));
        assert!(is_curated_yaml_path(Path::new(
            "/home/user/.config/boreal/curated.d"
        )));
        assert!(!is_curated_yaml_path(Path::new(
            "/tmp/curated.d/.10-gaming.yaml.swp"
        )));
        assert!(!is_curated_yaml_path(Path::new(
            "/tmp/curated.d/10-gaming.yaml~"
        )));
        assert!(!is_curated_yaml_path(Path::new("/tmp/curated.d/README.md")));
    }

    #[test]
    fn visible_curated_tabs_hides_power_audience_in_standard_mode() {
        let tabs = vec![
            dummy_tab("featured", "all"),
            dummy_tab("dev-systems", "power"),
            dummy_tab("ops-lab", "Power"),
            dummy_tab("privacy", "all"),
        ];

        let std_tabs = visible_curated_tabs(&tabs, false, true);
        let std_ids: Vec<&str> = std_tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(std_ids, vec!["featured", "privacy"]);

        let power_tabs = visible_curated_tabs(&tabs, true, true);
        let power_ids: Vec<&str> = power_tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            power_ids,
            vec!["featured", "dev-systems", "ops-lab", "privacy"]
        );
    }

    #[test]
    fn visible_curated_tabs_hides_fedora_picks_on_non_fedora_hosts() {
        let tabs = vec![
            dummy_tab("featured", "all"),
            dummy_tab("fedora-picks", "all"),
            dummy_tab("privacy", "all"),
        ];

        let fedora_ids: Vec<String> = visible_curated_tabs(&tabs, false, true)
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(fedora_ids, vec!["featured", "fedora-picks", "privacy"]);

        let non_fedora_ids: Vec<String> = visible_curated_tabs(&tabs, false, false)
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(non_fedora_ids, vec!["featured", "privacy"]);
    }

    #[test]
    fn source_mask_filter_handles_flatpak_rpm_and_union_cleanly() {
        let base = vec![
            dummy_hit("org.example.Flatpak", source_bits::FLATPAK_FLATHUB),
            dummy_hit("org.example.Rpm", source_bits::RPM_FEDORA),
            dummy_hit(
                "org.example.Both",
                source_bits::FLATPAK_FEDORA_OCI | source_bits::RPM_FEDORA,
            ),
            dummy_hit("org.example.Brew", source_bits::HOMEBREW),
        ];

        let mut fp = base.clone();
        apply_source_mask_filters(&mut fp, true, false, 60);
        let fp_ids: Vec<&str> = fp.iter().map(|h| h.canonical_id.as_str()).collect();
        assert_eq!(fp_ids, vec!["org.example.Flatpak", "org.example.Both"]);

        let mut rpm = base.clone();
        apply_source_mask_filters(&mut rpm, false, true, 60);
        let rpm_ids: Vec<&str> = rpm.iter().map(|h| h.canonical_id.as_str()).collect();
        assert_eq!(rpm_ids, vec!["org.example.Rpm", "org.example.Both"]);

        let mut both = base.clone();
        apply_source_mask_filters(&mut both, true, true, 2);
        let both_ids: Vec<&str> = both.iter().map(|h| h.canonical_id.as_str()).collect();
        assert_eq!(both_ids, vec!["org.example.Flatpak", "org.example.Rpm"]);
    }
}
