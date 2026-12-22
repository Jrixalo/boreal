//! Reusable Libadwaita cards, trust/source pills, dialogs, and zero-Frame-0-I/O async icon loaders.

use crate::state::{
    AppContext, DeferredIconRequest, primary_source_badge, source_mask_labels, trust_tier_badge,
};
use boreal_core::{AppKind, HomeCardDto, SearchHit};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

/// Create a compact semantic pill label with AT-SPI2 accessible description.
pub fn build_pill(text: &str, css_class: &str, accessible_label: Option<&str>) -> gtk4::Label {
    let lbl = gtk4::Label::builder()
        .label(text)
        .valign(gtk4::Align::Center)
        .css_classes(["boreal-pill", css_class])
        .build();
    if let Some(a11y) = accessible_label {
        lbl.update_property(&[gtk4::accessible::Property::Label(a11y)]);
    }
    lbl
}

/// Present a clean Libadwaita modal dialog wrapping arbitrary content.
pub fn present_adw_dialog(
    ctx: &Rc<AppContext>,
    title: &str,
    width: i32,
    height: i32,
    body: &impl IsA<gtk4::Widget>,
) {
    let header = adw::HeaderBar::new();
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(body)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));

    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(width)
        .content_height(height)
        .child(&toolbar)
        .build();

    let parent = ctx
        .window
        .borrow()
        .as_ref()
        .map(|w| w.clone().upcast::<gtk4::Widget>());
    dialog.present(parent.as_ref());
}

/// Bind a crisp symbolic placeholder immediately (ZERO synchronous raster I/O or PNG/WebP decoding
/// before `window.present()`!) and enqueue off-thread decoding strictly AFTER Frame-1 paint.
pub fn load_app_icon_into(
    ctx: &Rc<AppContext>,
    image: &gtk4::Image,
    local_path: Option<String>,
    canonical_id: String,
    origin_hint: Option<String>,
    app_kind: AppKind,
    pixel_size: i32,
) {
    image.set_pixel_size(pixel_size);
    let fallback_icon = match app_kind {
        AppKind::CliCurated | AppKind::CliTool | AppKind::Console => "utilities-terminal-symbolic",
        AppKind::Font => "font-x-generic-symbolic",
        AppKind::Addon | AppKind::ShellExtension => "application-x-addon-symbolic",
        _ => "application-x-executable-symbolic",
    };
    image.set_icon_name(Some(fallback_icon));

    let cache_key = format!(
        "{}:{}:{}",
        local_path.as_deref().unwrap_or(&canonical_id),
        origin_hint.as_deref().unwrap_or(""),
        pixel_size
    );
    if let Some(tex) = ctx.texture_cache.borrow().get(&cache_key) {
        image.set_paintable(Some(tex));
        return;
    }

    // Queue strictly for post-Frame-1 background decode + 4-icon-per-frame texture swap.
    ctx.enqueue_deferred_icon(DeferredIconRequest {
        image: image.downgrade(),
        local_path,
        canonical_id,
        origin_hint,
        pixel_size,
        cache_key,
    });
}

/// Build a crisp responsive storefront card from a [`HomeCardDto`].
pub fn build_home_card(
    ctx: &Rc<AppContext>,
    card: &HomeCardDto,
    on_activate: impl Fn(String) + 'static,
) -> gtk4::Button {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["boreal-card"])
        .width_request(260)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    let icon = gtk4::Image::new();
    load_app_icon_into(
        ctx,
        &icon,
        card.icon_local_path.clone(),
        card.canonical_id.clone(),
        Some(card.primary_source.clone()),
        card.app_kind,
        48,
    );
    top.append(&icon);

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let title_lbl = gtk4::Label::builder()
        .label(&card.display_name)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    title_col.append(&title_lbl);

    let summary_lbl = gtk4::Label::builder()
        .label(if card.summary.is_empty() {
            "Fedora & Flatpak application"
        } else {
            &card.summary
        })
        .xalign(0.0)
        .lines(2)
        .wrap(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption"])
        .build();
    title_col.append(&summary_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&card.canonical_id)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption", "monospace"])
            .build();
        title_col.append(&id_lbl);
    }

    top.append(&title_col);
    root.append(&top);

    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(card.trust_tier);
    pills.append(&build_pill(tier_txt, tier_css, Some(tier_txt)));

    let (src_txt, src_css) = primary_source_badge(&card.primary_source);
    let src_label = if card.source_count > 1 {
        format!("{src_txt} +{}", card.source_count - 1)
    } else {
        src_txt.to_string()
    };
    pills.append(&build_pill(&src_label, src_css, None));

    if card.installed {
        pills.append(&build_pill("Installed", "pill-safe", Some("Installed")));
    }

    root.append(&pills);

    let btn = gtk4::Button::builder()
        .child(&root)
        .css_classes(["boreal-card-button", "flat"])
        .build();
    btn.set_accessible_role(gtk4::AccessibleRole::Button);
    let a11y = format!(
        "{} — {} ({}, {})",
        card.display_name, card.summary, tier_txt, src_label
    );
    btn.update_property(&[gtk4::accessible::Property::Label(&a11y)]);

    let id = card.canonical_id.clone();
    btn.connect_clicked(move |_| on_activate(id.clone()));
    btn
}

/// Build a search result card from a [`SearchHit`], including matched binary highlight (`bin: rg`).
pub fn build_search_hit_card(
    ctx: &Rc<AppContext>,
    hit: &SearchHit,
    on_activate: impl Fn(String) + 'static,
) -> gtk4::Button {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["boreal-card"])
        .width_request(280)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();

    let icon = gtk4::Image::new();
    load_app_icon_into(
        ctx,
        &icon,
        hit.icon_local_path.clone(),
        hit.canonical_id.clone(),
        None,
        hit.app_kind,
        44,
    );
    top.append(&icon);

    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();

    let name_lbl = gtk4::Label::builder()
        .label(&hit.display_name)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    col.append(&name_lbl);

    let sum_lbl = gtk4::Label::builder()
        .label(&hit.summary)
        .xalign(0.0)
        .lines(2)
        .wrap(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption"])
        .build();
    col.append(&sum_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&hit.canonical_id)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label", "monospace"])
            .build();
        col.append(&id_lbl);
    }

    top.append(&col);
    root.append(&top);

    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(hit.trust_tier);
    pills.append(&build_pill(tier_txt, tier_css, Some(tier_txt)));

    if let Some(ref bin) = hit.matched_binary {
        pills.append(&build_pill(
            &format!("bin: {bin}"),
            "pill-accent",
            Some(&format!("Binary {bin}")),
        ));
    }

    let sources = source_mask_labels(hit.source_mask);
    if let Some(first) = sources.first() {
        let label = if sources.len() > 1 {
            format!("{first} +{}", sources.len() - 1)
        } else {
            (*first).to_string()
        };
        pills.append(&build_pill(&label, "pill-muted", None));
    }

    if hit.installed_mask != 0 {
        pills.append(&build_pill("Installed", "pill-safe", Some("Installed")));
    }
    if hit.has_security_update {
        pills.append(&build_pill("Security Update", "pill-danger", None));
    } else if hit.has_update {
        pills.append(&build_pill("Update", "pill-warn", None));
    }

    root.append(&pills);

    let btn = gtk4::Button::builder()
        .child(&root)
        .css_classes(["boreal-card-button", "flat"])
        .build();
    btn.set_accessible_role(gtk4::AccessibleRole::Button);
    let a11y = format!("{} — {} ({})", hit.display_name, hit.summary, tier_txt);
    btn.update_property(&[gtk4::accessible::Property::Label(&a11y)]);

    let id = hit.canonical_id.clone();
    btn.connect_clicked(move |_| on_activate(id.clone()));
    btn
}
