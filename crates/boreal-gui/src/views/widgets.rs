//! Reusable Jrixalo Design System v2.0.1 widgets, markup-safe Libadwaita builders,
//! responsive cards, semantic pills, dialogs, and zero-Frame-0-I/O async icon loaders.

use crate::state::{
    AppContext, DeferredIconRequest, primary_source_badge, source_mask_labels, trust_tier_badge,
};
use boreal_core::{AppKind, HomeCardDto, SearchHit};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

// ==================== Markup-Safe Libadwaita Builders ====================
//
// In libadwaita-rs, `ActionRow::builder().use_markup(false).title(...).subtitle(...)` applies
// GLib construct properties in alphabetical/LIFO order (`subtitle` -> `title` -> `use-markup`),
// causing Pango markup warnings on literal `&`, `<`, or `>`. These factories ALWAYS set
// `use_markup(false)` BEFORE setting title/subtitle, or escape markup-only fields with
// `glib::markup_escape_text`.

/// Build an `adw::ActionRow` that treats `title` and `subtitle` strictly as plain text.
pub fn plain_action_row(title: &str, subtitle: Option<&str>) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row
}

/// Build an `adw::SwitchRow` that treats `title` and `subtitle` strictly as plain text.
pub fn plain_switch_row(title: &str, subtitle: Option<&str>, active: bool) -> adw::SwitchRow {
    let row = adw::SwitchRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row.set_active(active);
    row
}

/// Build an `adw::ExpanderRow` that treats `title` and `subtitle` strictly as plain text.
pub fn plain_expander_row(title: &str, subtitle: Option<&str>) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row
}

/// Build an `adw::EntryRow` that treats `title` strictly as plain text.
pub fn plain_entry_row(title: &str, text: Option<&str>) -> adw::EntryRow {
    let row = adw::EntryRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    if let Some(val) = text {
        row.set_text(val);
    }
    row
}

/// Build an `adw::PreferencesGroup` with escaped plain-text `title` and `description`.
/// (`AdwPreferencesGroup` always parses Pango markup on both properties.)
pub fn plain_pref_group(title: &str, description: Option<&str>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    if !title.is_empty() {
        let escaped_title = glib::markup_escape_text(title);
        group.set_title(&escaped_title);
    }
    if let Some(desc) = description
        && !desc.is_empty()
    {
        let escaped_desc = glib::markup_escape_text(desc);
        group.set_description(Some(&escaped_desc));
    }
    group
}

/// Build an `adw::Banner` with `use_markup(false)` set before `title`.
pub fn plain_banner(title: &str) -> adw::Banner {
    let banner = adw::Banner::new("");
    banner.set_use_markup(false);
    banner.set_title(title);
    banner
}

/// Build an `adw::Toast` with `use_markup(false)` set before `title`.
pub fn plain_toast(title: &str) -> adw::Toast {
    let toast = adw::Toast::new("");
    toast.set_use_markup(false);
    toast.set_title(title);
    toast
}

/// Build an `adw::AlertDialog` carrying the `.jx` root class and plain-text body.
pub fn plain_alert_dialog(heading: &str, body: &str) -> adw::AlertDialog {
    let dlg = adw::AlertDialog::new(Some(heading), Some(body));
    dlg.set_body_use_markup(false);
    dlg.add_css_class("jx");
    dlg
}

// ==================== JX v2.0.1 Component Helpers ====================

/// Compact uppercase monospace eyebrow label (`.jx-label`).
pub fn jx_section_overline(text: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["jx-label"])
        .build()
}

/// Optional primary CTA button pair for [`jx_empty_state`].
pub type EmptyStateAction<'a> = (&'a str, Box<dyn Fn()>);

/// Dashed JX empty state card (`.jx-empty`) with optional primary CTA button.
pub fn jx_empty_state(
    icon_name: &str,
    title: &str,
    body: &str,
    action: Option<EmptyStateAction<'_>>,
) -> gtk4::Box {
    let box_ = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .halign(gtk4::Align::Fill)
        .hexpand(true)
        .css_classes(["jx-empty"])
        .build();

    let icon = gtk4::Image::builder()
        .icon_name(icon_name)
        .pixel_size(40)
        .halign(gtk4::Align::Center)
        .css_classes(["dim-label"])
        .build();
    box_.append(&icon);

    let title_lbl = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .css_classes(["title-3"])
        .build();
    box_.append(&title_lbl);

    if !body.is_empty() {
        let body_lbl = gtk4::Label::builder()
            .label(body)
            .halign(gtk4::Align::Center)
            .justify(gtk4::Justification::Center)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .max_width_chars(64)
            .css_classes(["jx-editorial"])
            .build();
        box_.append(&body_lbl);
    }

    if let Some((btn_label, cb)) = action {
        let btn = gtk4::Button::builder()
            .label(btn_label)
            .halign(gtk4::Align::Center)
            .margin_top(4)
            .css_classes(["suggested-action", "pill"])
            .build();
        btn.connect_clicked(move |_| cb());
        box_.append(&btn);
    }

    box_
}

/// Left-accented JX inline alert callout (`.jx-alert` + `tone-info|success|warning|danger`).
pub fn jx_alert(tone: &str, icon_name: &str, title: &str, detail: Option<&str>) -> gtk4::Box {
    let tone_class = match tone {
        "success" => "tone-success",
        "warning" => "tone-warning",
        "danger" => "tone-danger",
        _ => "tone-info",
    };

    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .hexpand(true)
        .css_classes(["jx-alert", tone_class])
        .build();

    let icon = gtk4::Image::builder()
        .icon_name(icon_name)
        .pixel_size(20)
        .valign(gtk4::Align::Start)
        .margin_top(2)
        .build();
    row.append(&icon);

    let text_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();

    let title_lbl = gtk4::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["heading"])
        .build();
    text_col.append(&title_lbl);

    if let Some(d) = detail
        && !d.is_empty()
    {
        let detail_lbl = gtk4::Label::builder()
            .label(d)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["caption", "dim-label"])
            .build();
        text_col.append(&detail_lbl);
    }

    row.append(&text_col);
    row
}

/// Tabular-numeral JX summary stat tile (`.jx-stat`).
pub fn jx_stat_card(label: &str, value: &str, note: Option<&str>) -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .css_classes(["jx-stat"])
        .build();

    card.append(&jx_section_overline(label));

    let val_lbl = gtk4::Label::builder()
        .label(value)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["jx-stat-value"])
        .build();
    card.append(&val_lbl);

    if let Some(n) = note
        && !n.is_empty()
    {
        let note_lbl = gtk4::Label::builder()
            .label(n)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label"])
            .build();
        card.append(&note_lbl);
    }

    card
}

/// Create a compact semantic pill label with ellipsization and AT-SPI2 accessible description.
pub fn build_pill(text: &str, css_class: &str, accessible_label: Option<&str>) -> gtk4::Label {
    let lbl = gtk4::Label::builder()
        .label(text)
        .valign(gtk4::Align::Center)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .max_width_chars(28)
        .css_classes(["boreal-pill", css_class])
        .build();
    if let Some(a11y) = accessible_label {
        lbl.update_property(&[gtk4::accessible::Property::Label(a11y)]);
    }
    lbl
}

/// Present a JX-themed Libadwaita modal dialog with an in-dialog `adw::ToastOverlay`,
/// safe height clamping (`<= 520px`), and an optional sticky bottom bar.
pub fn present_jx_dialog(
    ctx: &Rc<AppContext>,
    title: &str,
    width: i32,
    height: i32,
    body: &impl IsA<gtk4::Widget>,
    bottom_bar: Option<&impl IsA<gtk4::Widget>>,
) -> (adw::Dialog, adw::ToastOverlay) {
    let header = adw::HeaderBar::new();
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(body)
        .build();
    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&scrolled));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toast_overlay));
    if let Some(footer) = bottom_bar {
        toolbar.add_bottom_bar(footer);
    }

    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(width.clamp(320, 780))
        .content_height(height.clamp(240, 520))
        .child(&toolbar)
        .build();
    dialog.add_css_class("jx");

    let parent = ctx.window_widget();
    dialog.present(parent.as_ref());
    (dialog, toast_overlay)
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
    if let Some(tex) = ctx.get_cached_texture(&cache_key) {
        image.set_paintable(Some(&tex));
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
        .spacing(12)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card"])
        .width_request(240)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .vexpand(true)
        .build();

    let icon = gtk4::Image::builder().valign(gtk4::Align::Center).build();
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
        .spacing(4)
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

    let summary_text = if card.summary.trim().is_empty() {
        "Fedora & Flatpak application"
    } else {
        card.summary.trim()
    };
    let summary_lbl = gtk4::Label::builder()
        .label(summary_text)
        .xalign(0.0)
        .lines(2)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption"])
        .build();
    title_col.append(&summary_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&card.canonical_id)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption", "jx-mono"])
            .build();
        title_col.append(&id_lbl);
    }

    top.append(&title_col);
    root.append(&top);

    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(card.trust_tier);
    let compact_tier = tier_txt.split(" · ").next().unwrap_or(tier_txt);
    let tier_pill = build_pill(compact_tier, tier_css, Some(tier_txt));
    tier_pill.set_tooltip_text(Some(tier_txt));
    pills.append(&tier_pill);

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
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card-button"])
        .build();
    btn.set_accessible_role(gtk4::AccessibleRole::Button);
    let a11y = format!(
        "{} — {} ({}, {})",
        card.display_name, summary_text, tier_txt, src_label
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
        .spacing(12)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card"])
        .width_request(240)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .vexpand(true)
        .build();

    let icon = gtk4::Image::builder().valign(gtk4::Align::Center).build();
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
        .spacing(4)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let name_lbl = gtk4::Label::builder()
        .label(&hit.display_name)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    col.append(&name_lbl);

    let summary_text = if hit.summary.trim().is_empty() {
        "Fedora software package"
    } else {
        hit.summary.trim()
    };
    let sum_lbl = gtk4::Label::builder()
        .label(summary_text)
        .xalign(0.0)
        .lines(2)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption"])
        .build();
    col.append(&sum_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&hit.canonical_id)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label", "jx-mono"])
            .build();
        col.append(&id_lbl);
    }

    top.append(&col);
    root.append(&top);

    // Compact badge row capped cleanly to prevent horizontal blow-out on narrow widths.
    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(hit.trust_tier);
    let compact_tier = tier_txt.split(" · ").next().unwrap_or(tier_txt);
    let tier_pill = build_pill(compact_tier, tier_css, Some(tier_txt));
    tier_pill.set_tooltip_text(Some(tier_txt));
    pills.append(&tier_pill);

    if let Some(ref bin) = hit.matched_binary {
        pills.append(&build_pill(
            &format!("bin: {bin}"),
            "pill-accent",
            Some(&format!("Binary {bin}")),
        ));
    } else {
        let sources = source_mask_labels(hit.source_mask);
        if let Some(first) = sources.first() {
            let label = if sources.len() > 1 {
                format!("{first} +{}", sources.len() - 1)
            } else {
                (*first).to_string()
            };
            pills.append(&build_pill(&label, "pill-muted", None));
        }
    }

    if hit.has_security_update {
        pills.append(&build_pill(
            "Security",
            "pill-danger",
            Some("Security update"),
        ));
    } else if hit.has_update {
        pills.append(&build_pill("Update", "pill-warn", Some("Update available")));
    } else if hit.installed_mask != 0 {
        pills.append(&build_pill("Installed", "pill-safe", Some("Installed")));
    }

    root.append(&pills);

    let btn = gtk4::Button::builder()
        .child(&root)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card-button"])
        .build();
    btn.set_accessible_role(gtk4::AccessibleRole::Button);
    let a11y = format!("{} — {} ({})", hit.display_name, summary_text, tier_txt);
    btn.update_property(&[gtk4::accessible::Property::Label(&a11y)]);

    let id = hit.canonical_id.clone();
    btn.connect_clicked(move |_| on_activate(id.clone()));
    btn
}
