//! Unified Installed Library View across Flatpak, explicit RPM, Homebrew, and Managed AppImages
//! with live filter chips (`All`, `Flatpak`, `RPM`, `CLI`, `Updates`) clicking straight into the
//! 5-Tab Installed App Lifecycle Cockpit.

use crate::state::{AppContext, format_bytes, primary_source_badge};
use crate::views::detail::open_app_detail;
use crate::views::widgets::{build_pill, load_app_icon_into};
use boreal_backends::{
    AppImageBackend, DevToolBackend, DevToolsBackend, FlatpakBackend, LocalAppImageBackend,
};
use boreal_core::{AppKind, source_bits};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Debug, Clone)]
struct InstalledItem {
    canonical_id: String,
    display_name: String,
    summary: String,
    source_label: String,
    app_kind: AppKind,
    is_flatpak: bool,
    is_rpm: bool,
    is_cli: bool,
    has_update: bool,
    size_bytes: u64,
    icon_local_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstalledFilter {
    All,
    Flatpak,
    Rpm,
    Cli,
    Updates,
}

/// Build the Unified Installed Library page.
pub fn build_installed_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();

    let header_row = gtk4::Box::builder()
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
            .label("Installed Software")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    let count_lbl = gtk4::Label::builder()
        .label("Scanning installed Flatpaks, RPMs, Homebrew & AppImages…")
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    title_col.append(&count_lbl);
    header_row.append(&title_col);

    let quick_filter = gtk4::SearchEntry::builder()
        .placeholder_text("Filter installed…")
        .width_chars(22)
        .valign(gtk4::Align::Center)
        .build();
    header_row.append(&quick_filter);
    outer.append(&header_row);

    // Filter chip bar: All | Flatpak | RPM | CLI | Updates
    let chips_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let c_all = make_radio_chip("All", None, true);
    let c_fp = make_radio_chip("Flatpak", Some(&c_all), false);
    let c_rpm = make_radio_chip("RPM", Some(&c_all), false);
    let c_cli = make_radio_chip("CLI", Some(&c_all), false);
    let c_upd = make_radio_chip("Updates", Some(&c_all), false);

    for chip in [&c_all, &c_fp, &c_rpm, &c_cli, &c_upd] {
        chips_row.append(chip);
    }
    outer.append(&chips_row);

    let list_container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    outer.append(&list_container);

    let items_store: Rc<RefCell<Vec<InstalledItem>>> = Rc::new(RefCell::new(Vec::new()));
    let active_filter: Rc<RefCell<InstalledFilter>> = Rc::new(RefCell::new(InstalledFilter::All));

    let render_list: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let items_store = Rc::clone(&items_store);
        let active_filter = Rc::clone(&active_filter);
        let quick_filter = quick_filter.clone();
        let list_container = list_container.clone();
        let count_lbl = count_lbl.clone();

        Rc::new(move || {
            while let Some(ch) = list_container.first_child() {
                list_container.remove(&ch);
            }
            let filter = *active_filter.borrow();
            let q = quick_filter.text().trim().to_ascii_lowercase();
            let all = items_store.borrow();

            let matched: Vec<&InstalledItem> = all
                .iter()
                .filter(|item| {
                    let kind_ok = match filter {
                        InstalledFilter::All => true,
                        InstalledFilter::Flatpak => item.is_flatpak,
                        InstalledFilter::Rpm => item.is_rpm,
                        InstalledFilter::Cli => item.is_cli,
                        InstalledFilter::Updates => item.has_update,
                    };
                    if !kind_ok {
                        return false;
                    }
                    if q.is_empty() {
                        true
                    } else {
                        item.display_name.to_ascii_lowercase().contains(&q)
                            || item.canonical_id.to_ascii_lowercase().contains(&q)
                            || item.summary.to_ascii_lowercase().contains(&q)
                    }
                })
                .collect();

            count_lbl.set_label(&format!(
                "Showing {} of {} installed items (click any app to open the 5-Tab Lifecycle Cockpit)",
                matched.len(),
                all.len()
            ));

            if matched.is_empty() {
                let empty = adw::StatusPage::builder()
                    .icon_name("view-grid-symbolic")
                    .title("No Installed Apps Match Filter")
                    .description("Switch filter chips or run boreal-sync to index all installed RPM and Flatpak packages.")
                    .build();
                list_container.append(&empty);
                return;
            }

            let group = adw::PreferencesGroup::new();
            for item in matched.into_iter().take(200) {
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&item.display_name)
                    .subtitle(if item.summary.is_empty() {
                        &item.canonical_id
                    } else {
                        &item.summary
                    })
                    .activatable(true)
                    .build();

                let icon = gtk4::Image::new();
                load_app_icon_into(
                    &ctx,
                    &icon,
                    item.icon_local_path.clone(),
                    item.canonical_id.clone(),
                    Some(item.source_label.clone()),
                    item.app_kind,
                    36,
                );
                row.add_prefix(&icon);

                if item.has_update {
                    row.add_suffix(&build_pill("Update", "pill-warn", Some("Update available")));
                }
                if item.size_bytes > 0 {
                    row.add_suffix(&build_pill(
                        &format_bytes(item.size_bytes),
                        "pill-muted",
                        None,
                    ));
                }
                let (src_txt, src_css) = primary_source_badge(&item.source_label);
                row.add_suffix(&build_pill(src_txt, src_css, None));
                row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));

                let ctx_c = Rc::clone(&ctx);
                let id = item.canonical_id.clone();
                row.connect_activated(move |_| open_app_detail(&ctx_c, &id));
                group.add(&row);
            }
            list_container.append(&group);
        })
    };

    // Wire filter chips & search box
    for (chip, mode) in [
        (&c_all, InstalledFilter::All),
        (&c_fp, InstalledFilter::Flatpak),
        (&c_rpm, InstalledFilter::Rpm),
        (&c_cli, InstalledFilter::Cli),
        (&c_upd, InstalledFilter::Updates),
    ] {
        let af = Rc::clone(&active_filter);
        let render = Rc::clone(&render_list);
        chip.connect_toggled(move |b| {
            if b.is_active() {
                *af.borrow_mut() = mode;
                render();
            }
        });
    }
    {
        let render = Rc::clone(&render_list);
        quick_filter.connect_search_changed(move |_| render());
    }

    // Load installed items (catalog sync + live Flatpak/Homebrew/AppImage probe in background)
    let load_items: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let items_store = Rc::clone(&items_store);
        let render_list = Rc::clone(&render_list);

        Rc::new(move || {
            let mut base_items = Vec::new();
            let mut seen = HashSet::new();

            if let Some(db) = ctx.catalog.borrow().as_ref()
                && let Ok(apps) = db.list_installed_apps()
            {
                for a in apps {
                    let is_fp = (a.installed_mask
                        & (source_bits::FLATPAK_FLATHUB
                            | source_bits::FLATPAK_FEDORA_OCI
                            | source_bits::FLATPAK_OTHER))
                        != 0;
                    let is_rpm = (a.installed_mask
                        & (source_bits::RPM_FEDORA | source_bits::RPM_THIRDPARTY))
                        != 0;
                    let is_cli = matches!(
                        a.app_kind,
                        AppKind::Console | AppKind::CliCurated | AppKind::CliTool
                    );
                    let source_label = if is_fp {
                        if a.installed_mask & source_bits::FLATPAK_FLATHUB != 0 {
                            "Flathub"
                        } else {
                            "Fedora Flatpak"
                        }
                    } else if is_rpm {
                        "Fedora RPM"
                    } else {
                        "Installed"
                    };
                    seen.insert(a.canonical_id.clone());
                    base_items.push(InstalledItem {
                        canonical_id: a.canonical_id,
                        display_name: a.display_name,
                        summary: a.summary,
                        source_label: source_label.to_string(),
                        app_kind: a.app_kind,
                        is_flatpak: is_fp,
                        is_rpm,
                        is_cli,
                        has_update: a.has_update,
                        size_bytes: 0,
                        icon_local_path: a.icon_local_path,
                    });
                }
            }

            *items_store.borrow_mut() = base_items.clone();
            render_list();

            // Merge live Flatpak, Homebrew & AppImage entries off the UI thread
            let items_store_bg = Rc::clone(&items_store);
            let render_bg = Rc::clone(&render_list);
            ctx.spawn_bg(
                async move {
                    let mut extra = Vec::new();
                    if let Ok(fp_refs) = FlatpakBackend::new().list_installed_refs(false) {
                        for r in fp_refs {
                            if !seen.contains(&r.app_id) {
                                let name =
                                    r.app_id.rsplit('.').next().unwrap_or(&r.app_id).to_string();
                                extra.push(InstalledItem {
                                    canonical_id: r.app_id.clone(),
                                    display_name: name,
                                    summary: format!(
                                        "Flatpak ({} · {})",
                                        r.origin,
                                        r.scope.as_str()
                                    ),
                                    source_label: r.origin,
                                    app_kind: AppKind::Desktop,
                                    is_flatpak: true,
                                    is_rpm: false,
                                    is_cli: false,
                                    has_update: false,
                                    size_bytes: r.install_bytes,
                                    icon_local_path: None,
                                });
                            }
                        }
                    }
                    if let Ok(tools) = DevToolsBackend::new().list_installed_tools().await {
                        for t in tools {
                            let cid = format!("{}:{}", t.provider, t.name);
                            if !seen.contains(&cid) {
                                extra.push(InstalledItem {
                                    canonical_id: cid,
                                    display_name: t.name,
                                    summary: format!("{} {}", t.provider, t.version),
                                    source_label: t.provider,
                                    app_kind: AppKind::CliTool,
                                    is_flatpak: false,
                                    is_rpm: false,
                                    is_cli: true,
                                    has_update: false,
                                    size_bytes: 0,
                                    icon_local_path: None,
                                });
                            }
                        }
                    }
                    if let Ok(imgs) = LocalAppImageBackend::new().list_managed().await {
                        for img in imgs {
                            extra.push(InstalledItem {
                                canonical_id: format!("appimage:{}", img.id),
                                display_name: img.name,
                                summary: format!(
                                    "Managed AppImage ({})",
                                    img.binary_path.display()
                                ),
                                source_label: "AppImage".to_string(),
                                app_kind: AppKind::Desktop,
                                is_flatpak: false,
                                is_rpm: false,
                                is_cli: false,
                                has_update: false,
                                size_bytes: img.disk_bytes,
                                icon_local_path: img.icon_path.map(|p| p.display().to_string()),
                            });
                        }
                    }
                    extra
                },
                move |extra| {
                    let mut store = items_store_bg.borrow_mut();
                    store.extend(extra);
                    store.sort_by(|a, b| {
                        a.display_name
                            .to_ascii_lowercase()
                            .cmp(&b.display_name.to_ascii_lowercase())
                    });
                    drop(store);
                    render_bg();
                },
            );
        })
    };

    load_items();
    {
        let load = Rc::clone(&load_items);
        ctx.register_reload_hook(move || load());
    }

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
