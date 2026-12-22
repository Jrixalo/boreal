//! Explore Storefront View:
//! - Live curated tab strip loaded from `data/curated.d/*.yaml` + `~/.config/boreal/curated.d/`
//!   with zero-dependency `gio::File::monitor_directory` live YAML hot-reload (scheduled after Frame-1)
//! - Multi-facet filter pill bar (`Verified`, `Strict Sandbox`, `Wayland`, `FOSS`, `Zero Anti-Features`, `CLI Only`)
//! - Hero pick banner + responsive `gtk4::FlowBox` cards rendered instantaneously on Frame-0 from
//!   `home_cache` with crisp symbolic placeholders (ZERO synchronous raster I/O before `window.present()`)
//! - Below-the-fold curated sections & 4-icon-per-frame background icon decoding triggered strictly AFTER Frame-1
//! - Crisp empty-catalog onboarding banner with 1-click "Build Catalog Now" (`boreal-sync`)
//! - Reusable live Search Results page for top `SearchEntry` queries.

use crate::state::{
    AppContext, CuratedSection, CuratedTab, curated_watch_dirs, load_curated_tabs_for_paths,
    source_mask_labels,
};
use crate::views::detail::open_app_detail;
use crate::views::widgets::{build_home_card, build_pill, build_search_hit_card};
use boreal_core::{AppKind, HomeCardDto, SearchFilters, SearchHit, TrustTier};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// Build the primary Explore page (rendered immediately on Frame-0 from `home_cache`).
pub fn build_explore_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();

    let clamp = adw::Clamp::builder()
        .maximum_size(1280)
        .tightening_threshold(800)
        .child(&outer)
        .build();

    // 1. Empty-catalog onboarding banner slot (only allocates adw::Banner when catalog is absent).
    let onboarding_slot = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();
    let onboarding_banner: Rc<RefCell<Option<adw::Banner>>> = Rc::new(RefCell::new(None));
    outer.append(&onboarding_slot);

    // 2. Curated Tab Strip (loaded from data/curated.d/*.yaml + ~/.config/boreal/curated.d/).
    let tab_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let tab_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    tab_scroller.set_child(Some(&tab_bar));
    outer.append(&tab_scroller);

    // 3. Multi-Facet Filter Pill Bar
    let filter_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let filter_label = gtk4::Label::builder()
        .label("Filters:")
        .css_classes(["dim-label", "caption"])
        .margin_end(4)
        .build();
    filter_box.append(&filter_label);

    let f_verified = make_filter_chip("Verified", "Filter verified publishers only");
    let f_sandbox = make_filter_chip("Strict Sandbox", "Filter strict sandbox Flatpaks");
    let f_wayland = make_filter_chip("Wayland", "Filter Wayland native applications");
    let f_foss = make_filter_chip("FOSS", "Filter Free and Open Source software");
    let f_zero_af = make_filter_chip("Zero Anti-Features", "Hide apps with anti-features");
    let f_cli = make_filter_chip("CLI Only", "Filter terminal and CLI tools");
    let clear_filters_btn = gtk4::Button::builder()
        .label("Reset")
        .css_classes(["flat", "caption"])
        .visible(false)
        .build();

    for chip in [
        &f_verified,
        &f_sandbox,
        &f_wayland,
        &f_foss,
        &f_zero_af,
        &f_cli,
    ] {
        filter_box.append(chip);
    }
    filter_box.append(&clear_filters_btn);

    let filter_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .child(&filter_box)
        .build();
    outer.append(&filter_scroll);

    // 4. Dynamic content container (either Curated Storefront OR Filtered Grid).
    let content_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(20)
        .build();
    outer.append(&content_box);

    let active_tab_id: Rc<RefCell<String>> = Rc::new(RefCell::new(
        ctx.curated_tabs
            .borrow()
            .first()
            .map(|t| t.id.clone())
            .unwrap_or_else(|| "featured".to_string()),
    ));
    let render_epoch: Rc<Cell<u64>> = Rc::new(Cell::new(0));

    let read_filters = {
        let f_verified = f_verified.clone();
        let f_sandbox = f_sandbox.clone();
        let f_wayland = f_wayland.clone();
        let f_foss = f_foss.clone();
        let f_zero_af = f_zero_af.clone();
        let f_cli = f_cli.clone();
        move || SearchFilters {
            verified_only: f_verified.is_active(),
            strict_sandbox_only: f_sandbox.is_active(),
            wayland_only: f_wayland.is_active(),
            foss_only: f_foss.is_active(),
            zero_anti_features: f_zero_af.is_active(),
            cli_only: f_cli.is_active(),
            limit: 60,
            ..SearchFilters::default()
        }
    };

    let render_explore: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let onboarding_slot = onboarding_slot.clone();
        let onboarding_banner = Rc::clone(&onboarding_banner);
        let content_box = content_box.clone();
        let active_tab_id = Rc::clone(&active_tab_id);
        let render_epoch = Rc::clone(&render_epoch);
        let clear_filters_btn = clear_filters_btn.clone();
        let read_filters = read_filters.clone();

        Rc::new(move || {
            let epoch = render_epoch.get().wrapping_add(1);
            render_epoch.set(epoch);

            let has_catalog = ctx.catalog.borrow().is_some();
            if has_catalog {
                if let Some(banner) = onboarding_banner.borrow().as_ref() {
                    banner.set_revealed(false);
                }
            } else {
                let mut slot_ref = onboarding_banner.borrow_mut();
                let banner = slot_ref.get_or_insert_with(|| {
                    let b = adw::Banner::builder()
                        .title("Software catalog is not built yet — run boreal-sync to index Fedora RPMs, Flathub & Flatpak apps.")
                        .button_label("Build Catalog Now")
                        .build();
                    let ctx_sync = Rc::clone(&ctx);
                    b.connect_button_clicked(move |_| {
                        ctx_sync.trigger_catalog_sync();
                    });
                    onboarding_slot.append(&b);
                    b
                });
                banner.set_revealed(true);
            }

            let filters = read_filters();
            let any_filter = filters.verified_only
                || filters.strict_sandbox_only
                || filters.wayland_only
                || filters.foss_only
                || filters.zero_anti_features
                || filters.cli_only;
            clear_filters_btn.set_visible(any_filter);

            if any_filter {
                render_filtered_results(&ctx, &content_box, filters);
            } else {
                let tab_id = active_tab_id.borrow().clone();
                render_curated_tab(&ctx, &content_box, &tab_id, &render_epoch, epoch);
            }
        })
    };

    // Reusable tab strip builder (used on Frame-0 AND live YAML hot-reloads!)
    let rebuilding_tabs = Rc::new(Cell::new(false));
    let rebuild_tab_bar: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let tab_bar = tab_bar.clone();
        let active_tab_id = Rc::clone(&active_tab_id);
        let render_explore = Rc::clone(&render_explore);
        let rebuilding_tabs = Rc::clone(&rebuilding_tabs);

        Rc::new(move || {
            rebuilding_tabs.set(true);
            clear_box(&tab_bar);

            let tabs = ctx.curated_tabs.borrow().clone();
            let current = active_tab_id.borrow().clone();
            let selected_id = if tabs.iter().any(|t| t.id == current) {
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
                let btn = gtk4::ToggleButton::builder()
                    .label(&tab.title)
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

                let tid = tab.id.clone();
                let active_tab_id = Rc::clone(&active_tab_id);
                let render_explore = Rc::clone(&render_explore);
                let rebuilding = Rc::clone(&rebuilding_tabs);
                btn.connect_toggled(move |b| {
                    if rebuilding.get() {
                        return;
                    }
                    if b.is_active() {
                        *active_tab_id.borrow_mut() = tid.clone();
                        render_explore();
                    }
                });
                tab_bar.append(&btn);
            }
            rebuilding_tabs.set(false);
        })
    };

    rebuild_tab_bar();

    // Wire filter chips
    for chip in [
        &f_verified,
        &f_sandbox,
        &f_wayland,
        &f_foss,
        &f_zero_af,
        &f_cli,
    ] {
        let render_explore = Rc::clone(&render_explore);
        chip.connect_toggled(move |_| render_explore());
    }

    {
        let f_verified = f_verified.clone();
        let f_sandbox = f_sandbox.clone();
        let f_wayland = f_wayland.clone();
        let f_foss = f_foss.clone();
        let f_zero_af = f_zero_af.clone();
        let f_cli = f_cli.clone();
        clear_filters_btn.connect_clicked(move |_| {
            f_verified.set_active(false);
            f_sandbox.set_active(false);
            f_wayland.set_active(false);
            f_foss.set_active(false);
            f_zero_af.set_active(false);
            f_cli.set_active(false);
        });
    }

    // Initial Frame-0 render (instant from home_cache — ZERO raster I/O!)
    render_explore();

    // Hot-reload Explore when `boreal-sync` swaps a fresh catalog generation
    {
        let render_explore = Rc::clone(&render_explore);
        ctx.register_reload_hook(move || render_explore());
    }

    // Install zero-dependency `gio::File::monitor_directory` live YAML watchers strictly AFTER Frame-1!
    {
        let ctx_w = Rc::clone(ctx);
        let tab_bar_weak = tab_bar.downgrade();
        let rebuild_tabs = Rc::clone(&rebuild_tab_bar);
        let render_exp = Rc::clone(&render_explore);
        ctx.schedule_after_frame1(move || {
            install_curated_yaml_watchers(&ctx_w, tab_bar_weak, rebuild_tabs, render_exp);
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
fn install_curated_yaml_watchers(
    ctx: &Rc<AppContext>,
    tab_bar_weak: glib::WeakRef<gtk4::Box>,
    rebuild_tab_bar: Rc<dyn Fn()>,
    render_explore: Rc<dyn Fn()>,
) {
    let mut monitors = ctx.curated_monitors.borrow_mut();
    monitors.clear();

    let mut watch_dirs = curated_watch_dirs(&ctx.paths);
    // Also watch `~/.config/boreal` (or `--root/config`) if `curated.d` does not exist yet
    // so creating `curated.d/` at runtime triggers a live reload cleanly.
    let user_curated = ctx.paths.config_dir.join("curated.d");
    if !user_curated.is_dir() && ctx.paths.config_dir.is_dir() {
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
        let rebuild_c = Rc::clone(&rebuild_tab_bar);
        let render_c = Rc::clone(&render_explore);
        let debounce_slot = Rc::clone(&pending_reload);

        monitor.connect_changed(move |_, file, other_file, event| {
            if !is_relevant_curated_event(file, other_file, event) {
                return;
            }
            if let Some(old) = debounce_slot.borrow_mut().take() {
                old.remove();
            }
            let ctx_w = ctx_weak.clone();
            let tb_w = tab_bar_w.clone();
            let reb = Rc::clone(&rebuild_c);
            let ren = Rc::clone(&render_c);
            let slot = Rc::clone(&debounce_slot);
            let src_id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                *slot.borrow_mut() = None;
                let (Some(ctx), Some(_tb)) = (ctx_w.upgrade(), tb_w.upgrade()) else {
                    return;
                };
                let fresh = load_curated_tabs_for_paths(&ctx.paths);
                if fresh != *ctx.curated_tabs.borrow() {
                    *ctx.curated_tabs.borrow_mut() = fresh;
                    reb();
                    ren();
                    ctx.toast("Curated Explore tabs reloaded");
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

    let tab: Option<CuratedTab> = ctx
        .curated_tabs
        .borrow()
        .iter()
        .find(|t| t.id == tab_id)
        .cloned()
        .or_else(|| ctx.curated_tabs.borrow().first().cloned());

    let Some(tab) = tab else {
        return;
    };

    // Hero Pick Banner
    if let Some(ref hero) = tab.hero {
        let hero_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["boreal-hero"])
            .build();

        let text_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .build();

        let eyebrow = gtk4::Label::builder()
            .label(format!("FEATURED · {}", tab.title.to_uppercase()))
            .xalign(0.0)
            .css_classes(["caption", "accent"])
            .build();
        text_col.append(&eyebrow);

        let headline = gtk4::Label::builder()
            .label(&hero.headline)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["title-1"])
            .build();
        text_col.append(&headline);

        if !hero.tagline.is_empty() {
            let tag = gtk4::Label::builder()
                .label(&hero.tagline)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label"])
                .build();
            text_col.append(&tag);
        }

        hero_box.append(&text_col);

        let open_btn = gtk4::Button::builder()
            .label("Explore Pick")
            .valign(gtk4::Align::Center)
            .css_classes(["suggested-action", "pill"])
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
        hero_box.append(&open_btn);
        container.append(&hero_box);
    }

    // Frame-0 `home_cache` section when viewing Featured tab & pre-populated cards exist.
    let cached_home_cards = ctx.home_cards.borrow().clone();
    if tab.id == "featured" && !cached_home_cards.is_empty() {
        let initial_slice = if ctx.is_frame1_painted() {
            &cached_home_cards[..]
        } else {
            // Paint the above-the-fold grid immediately on Frame-0 (zero extra SQLite lookups!)
            let limit = cached_home_cards.len().min(6);
            &cached_home_cards[..limit]
        };
        append_cards_section(
            ctx,
            container,
            "Ready on Fedora",
            "Loaded instantaneously from Boreal's Frame-1 home cache",
            Some("Frame-1 Cached"),
            initial_slice,
        );
    }

    // Empty catalog prominent onboarding card when DB isn't synced yet
    if ctx.catalog.borrow().is_none() {
        let status = adw::StatusPage::builder()
            .icon_name("system-software-install-symbolic")
            .title("Welcome to Boreal")
            .description("Build your local Fedora RPM, Flatpak, and CLI catalog in ~2 seconds with zero background daemon bloat.")
            .build();

        let sync_btn = gtk4::Button::builder()
            .label("Build Catalog Now")
            .halign(gtk4::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        {
            let ctx = Rc::clone(ctx);
            sync_btn.connect_clicked(move |_| ctx.trigger_catalog_sync());
        }
        status.set_child(Some(&sync_btn));
        container.append(&status);
    }

    // On Frame-0 with a populated `home_cache`, defer remaining `home_cache` cards and
    // below-the-fold YAML sections (and their SQLite lookups) strictly until AFTER Frame-1 paint
    // so cold start stays <115 ms & low RSS!
    if !ctx.is_frame1_painted() && tab.id == "featured" && !cached_home_cards.is_empty() {
        let ctx_post = Rc::clone(ctx);
        let container_weak = container.downgrade();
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
            if cached.len() > 6 {
                append_cards_section(
                    &ctx_post,
                    &container,
                    "More Ready on Fedora",
                    "Additional verified Fedora & Flathub picks",
                    None,
                    &cached[6..],
                );
            }
            render_yaml_sections(&ctx_post, &container, &sections, &cached);
            ctx_post.schedule_deferred_icon_decode();
        });
        return;
    }

    render_yaml_sections(ctx, container, &tab.sections, &cached_home_cards);
}

fn render_yaml_sections(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    sections: &[CuratedSection],
    cached_home_cards: &[HomeCardDto],
) {
    let cached_by_id: HashMap<&str, &HomeCardDto> = cached_home_cards
        .iter()
        .map(|c| (c.canonical_id.as_str(), c))
        .collect();

    for section in sections {
        let mut cards = Vec::new();
        {
            let cat_ref = ctx.catalog.borrow();
            for app_id in &section.apps {
                if let Some(cached) = cached_by_id.get(app_id.as_str()) {
                    cards.push((*cached).clone());
                    continue;
                }
                if let Some(db) = cat_ref.as_ref()
                    && let Ok(Some(app)) = db.get_app_by_canonical_id(app_id)
                {
                    let sources = source_mask_labels(app.source_mask);
                    let primary = sources.first().copied().unwrap_or("Flathub").to_string();
                    cards.push(HomeCardDto {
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
                    });
                    continue;
                }

                // Graceful curated showcase card even before initial sync completes
                let nice_name = app_id
                    .rsplit('.')
                    .next()
                    .unwrap_or(app_id)
                    .replace('_', " ");
                cards.push(HomeCardDto {
                    app_id: 0,
                    canonical_id: app_id.clone(),
                    app_kind: AppKind::Desktop,
                    display_name: nice_name,
                    summary: section.subtitle.clone(),
                    icon_local_path: None,
                    icon_remote_url: None,
                    accent_color_hex: None,
                    trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                    is_verified: true,
                    is_foss: true,
                    primary_source: "Flathub".to_string(),
                    source_count: 1,
                    installed: false,
                });
            }

            // Include curated CLI starter stack items (only load overlay if section lists CLI tools)
            if !section.cli_tools.is_empty() {
                let overlay = ctx.cli_overlay();
                for cli_name in &section.cli_tools {
                    if let Some(entry) = overlay
                        .iter()
                        .find(|e| e.rpm == *cli_name || e.name == *cli_name)
                    {
                        cards.push(HomeCardDto {
                            app_id: 0,
                            canonical_id: format!("cli:{}", entry.rpm),
                            app_kind: AppKind::CliCurated,
                            display_name: entry.name.clone(),
                            summary: entry.summary.clone(),
                            icon_local_path: None,
                            icon_remote_url: None,
                            accent_color_hex: None,
                            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                            is_verified: true,
                            is_foss: true,
                            primary_source: "Fedora RPM".to_string(),
                            source_count: if entry.homebrew.is_some() { 2 } else { 1 },
                            installed: false,
                        });
                    }
                }
            }
        }

        if !cards.is_empty() {
            append_cards_section(
                ctx,
                container,
                &section.title,
                &section.subtitle,
                section.badge.as_deref(),
                &cards,
            );
        }
    }
}

fn append_cards_section(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    title: &str,
    subtitle: &str,
    badge: Option<&str>,
    cards: &[HomeCardDto],
) {
    let section_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();

    title_col.append(
        &gtk4::Label::builder()
            .label(title)
            .xalign(0.0)
            .css_classes(["title-3"])
            .build(),
    );
    if !subtitle.is_empty() {
        title_col.append(
            &gtk4::Label::builder()
                .label(subtitle)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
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
        .column_spacing(12)
        .row_spacing(12)
        .homogeneous(true)
        .max_children_per_line(4)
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
}

fn render_filtered_results(ctx: &Rc<AppContext>, container: &gtk4::Box, filters: SearchFilters) {
    clear_box(container);

    let loading = gtk4::Label::builder()
        .label("Filtering catalog…")
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build();
    container.append(&loading);

    let gen_id = ctx.search_debounce.bump("");
    let rx = ctx.search_client().query(gen_id, String::new(), filters);
    let container_weak = container.downgrade();
    let ctx_weak = Rc::downgrade(ctx);

    glib::MainContext::default().spawn_local(async move {
        let Ok((resp_gen, result)) = rx.await else {
            return;
        };
        let (Some(container), Some(ctx)) = (container_weak.upgrade(), ctx_weak.upgrade()) else {
            return;
        };
        if !ctx.search_debounce.is_current(resp_gen) {
            return;
        }
        clear_box(&container);

        match result {
            Ok(hits) if !hits.is_empty() => {
                let hdr = gtk4::Label::builder()
                    .label(format!("{} matching applications", hits.len()))
                    .xalign(0.0)
                    .css_classes(["title-3"])
                    .build();
                container.append(&hdr);

                let flow = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .column_spacing(12)
                    .row_spacing(12)
                    .homogeneous(true)
                    .max_children_per_line(4)
                    .min_children_per_line(1)
                    .build();

                for hit in &hits {
                    let ctx_c = Rc::clone(&ctx);
                    let card = build_search_hit_card(&ctx, hit, move |id| {
                        open_app_detail(&ctx_c, &id);
                    });
                    flow.insert(&card, -1);
                }
                container.append(&flow);
            }
            Ok(_) => {
                let empty = adw::StatusPage::builder()
                    .icon_name("system-search-symbolic")
                    .title("No Matching Applications")
                    .description("Try relaxing one or more trust/sandbox filters or run boreal-sync to populate the full catalog.")
                    .build();
                container.append(&empty);
            }
            Err(err) => {
                let empty = adw::StatusPage::builder()
                    .icon_name("dialog-error-symbolic")
                    .title("Filter Query Failed")
                    .description(&err)
                    .build();
                container.append(&empty);
            }
        }
    });
}

/// Build a dedicated Search Results page pushed/updated on `NavigationView` during live search.
pub fn build_search_results_page(
    ctx: &Rc<AppContext>,
    query: &str,
    hits: &[SearchHit],
) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();

    let hdr = gtk4::Label::builder()
        .label(format!("Search results for \"{query}\" ({})", hits.len()))
        .xalign(0.0)
        .css_classes(["title-2"])
        .build();
    outer.append(&hdr);

    if hits.is_empty() {
        let status = adw::StatusPage::builder()
            .icon_name("system-search-symbolic")
            .title("No Results Found")
            .description("Try operators like bin:rg, rpm:ripgrep, flatpak:firefox, verified:yes, or sync the catalog.")
            .build();
        outer.append(&status);
    } else {
        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(12)
            .row_spacing(12)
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
        outer.append(&flow);
    }

    let clamp = adw::Clamp::builder()
        .maximum_size(1200)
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
}
