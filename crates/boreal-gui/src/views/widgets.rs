// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Reusable Jrixalo Design System v2.0.1 widgets, markup-safe Libadwaita builders,
//! responsive cards, semantic pills, dialogs, and zero-Frame-0-I/O async icon loaders.

use crate::icons::app_kind_icon_and_tone_for_item;
use crate::state::{
    AppContext, DeferredIconRequest, primary_source_badge, source_mask_labels, trust_tier_badge,
};
use boreal_core::notices::{ContextualNoticeKind, contextual_notice};
use boreal_core::{AppKind, HomeCardDto, SearchHit};
use gtk4::gio;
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

/// Add a leading symbolic icon to an `adw::ActionRow`.
pub fn row_icon(row: &adw::ActionRow, icon_name: &str) {
    row.add_prefix(&gtk4::Image::from_icon_name(icon_name));
}

/// Add a leading symbolic icon to an `adw::SwitchRow`.
pub fn switch_row_icon(row: &adw::SwitchRow, icon_name: &str) {
    row.add_prefix(&gtk4::Image::from_icon_name(icon_name));
}

/// Add a leading symbolic icon to an `adw::ExpanderRow`.
pub fn expander_row_icon(row: &adw::ExpanderRow, icon_name: &str) {
    row.add_prefix(&gtk4::Image::from_icon_name(icon_name));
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
            .css_classes(["suggested-action"])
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
        .max_width_chars(76)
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
            .max_width_chars(76)
            .css_classes(["caption", "dim-label"])
            .build();
        text_col.append(&detail_lbl);
    }

    row.append(&text_col);
    row
}

/// Build the concise inline contextual safety notice used by operation dialogs.
pub fn contextual_notice_alert(kind: ContextualNoticeKind) -> gtk4::Box {
    let notice = contextual_notice(kind);
    jx_alert(
        notice.severity,
        notice.icon,
        notice.title,
        Some(notice.detail),
    )
}

/// Confirm with the user before opening an external HTTP(S) website, naming the exact
/// destination and explaining that the destination receives ordinary request metadata.
pub fn confirm_open_external_url(ctx: &Rc<AppContext>, url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        ctx.toast("Blocked non-HTTP(S) link for safety");
        return;
    }
    let notice = contextual_notice(ContextualNoticeKind::ExternalWebsite);
    let body = format!("{}\n\nDestination:\n{trimmed}", notice.detail);
    let dlg = plain_alert_dialog(notice.title, &body);
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("open", "Open Website");
    dlg.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dlg.set_default_response(Some("cancel"));
    dlg.set_close_response("cancel");

    let ctx_c = Rc::clone(ctx);
    let url_c = trimmed.to_string();
    let parent = ctx
        .window_widget()
        .unwrap_or_else(|| ctx.nav_view.clone().upcast::<gtk4::Widget>());
    dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
        if resp != "open" {
            return;
        }
        let launcher = gtk4::UriLauncher::new(&url_c);
        let ctx_weak = Rc::downgrade(&ctx_c);
        let url_owned = url_c.clone();
        launcher.launch(
            ctx_c.window().as_ref(),
            None::<&gio::Cancellable>,
            move |res| {
                if let Err(err) = res
                    && let Some(ctx) = ctx_weak.upgrade()
                {
                    ctx.toast(&format!("Could not open {url_owned}: {err}"));
                }
            },
        );
    });
}

/// Safely configure `ellipsize` + `max_width_chars` on a `gtk4::Label` without triggering
/// GTK4's `natural_width < min_width` warning when short strings (e.g. `"fd"`, `"0"`, `"MIT"`)
/// measure narrower in pixels than the `"…"` ellipsis glyph.
pub fn apply_safe_ellipsize(lbl: &gtk4::Label, max_chars: i32) {
    if lbl.text().chars().count() > 5 {
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        lbl.set_max_width_chars(max_chars);
    } else {
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        lbl.set_max_width_chars(-1);
    }
}

/// Compact tabular-numeral JX summary stat tile (`.jx-stat`) sized to fit 4-across cleanly.
pub fn jx_stat_card(label: &str, value: &str, note: Option<&str>) -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .width_request(132)
        .css_classes(["jx-stat"])
        .build();

    let overline = jx_section_overline(label);
    apply_safe_ellipsize(&overline, 20);
    card.append(&overline);

    let val_lbl = gtk4::Label::builder()
        .label(value)
        .xalign(0.0)
        .css_classes(["jx-stat-value"])
        .build();
    apply_safe_ellipsize(&val_lbl, 14);
    card.append(&val_lbl);

    if let Some(n) = note
        && !n.is_empty()
    {
        let note_lbl = gtk4::Label::builder()
            .label(n)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        apply_safe_ellipsize(&note_lbl, 22);
        card.append(&note_lbl);
    }

    card
}

/// Create a compact semantic pill label with ellipsization and AT-SPI2 accessible description.
pub fn build_pill(text: &str, css_class: &str, accessible_label: Option<&str>) -> gtk4::Label {
    let lbl = gtk4::Label::builder()
        .label(text)
        .valign(gtk4::Align::Center)
        .css_classes(["boreal-pill", css_class])
        .build();
    apply_safe_ellipsize(&lbl, 28);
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

/// Synchronous `GtkIconTheme` lookup for `icon_name` at `pixel_size`
/// (0 when the theme has no such icon). Pure theme metadata — no disk decode.
fn theme_icon_paintable(icon_name: &str, pixel_size: i32) -> Option<gtk4::IconPaintable> {
    let display = gtk4::gdk::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    if !theme.has_icon(icon_name) {
        return None;
    }
    Some(theme.lookup_icon(
        icon_name,
        &[],
        pixel_size.max(16),
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    ))
}

/// Bind a crisp custom Boreal vector icon immediately (ZERO synchronous raster I/O or PNG/WebP
/// decoding before `window.present()`!) and enqueue off-thread decoding strictly AFTER Frame-1 paint.
#[allow(clippy::too_many_arguments)]
pub fn load_app_icon_into(
    ctx: &Rc<AppContext>,
    image: &gtk4::Image,
    local_path: Option<String>,
    canonical_id: String,
    origin_hint: Option<String>,
    app_kind: AppKind,
    categories: &[String],
    pixel_size: i32,
) {
    let (fallback_icon, _) = app_kind_icon_and_tone_for_item(app_kind, &canonical_id, categories);
    // Instant theme-icon fast path: a synchronous IconTheme lookup by canonical ID
    // (no file I/O) covers flatpak-export and system-icon apps immediately, instead
    // of leaving the generic package glyph up until the deferred raster decoder runs.
    if let Some(paintable) = theme_icon_paintable(&canonical_id, pixel_size) {
        let target_px = pixel_size;
        let img = image.clone();
        img.set_pixel_size(target_px);
        img.set_paintable(Some(&paintable));
        mark_parent_tile_raster(&img);
        return;
    }
    let symbolic_size = if pixel_size >= 56 {
        (pixel_size * 58) / 100
    } else if pixel_size >= 40 {
        22
    } else {
        18
    };
    image.set_pixel_size(symbolic_size);
    image.set_icon_name(Some(fallback_icon));

    let cache_key = format!(
        "{}:{}:{}",
        local_path.as_deref().unwrap_or(&canonical_id),
        origin_hint.as_deref().unwrap_or(""),
        pixel_size
    );
    if let Some(tex) = ctx.get_cached_texture(&cache_key) {
        image.set_pixel_size(pixel_size);
        image.set_paintable(Some(&tex));
        mark_parent_tile_raster(image);
        return;
    }

    // Upgrade pixel_size to full container size as soon as the raster paintable swaps in.
    let target_px = pixel_size;
    image.connect_paintable_notify(move |img| {
        if img.paintable().is_some() {
            img.set_pixel_size(target_px);
            mark_parent_tile_raster(img);
        }
    });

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

fn mark_parent_tile_raster(image: &gtk4::Image) {
    if let Some(parent) = image.parent()
        && parent.has_css_class("jx-app-icon-tile")
    {
        parent.add_css_class("tile-has-raster");
    }
}

/// Build a sculpted rounded icon container (`.jx-app-icon-tile`) framing either a decoded
/// AppStream raster icon or a tonal custom category vector emblem (never a naked grey cog).
pub fn build_app_icon_tile(
    ctx: &Rc<AppContext>,
    local_path: Option<String>,
    canonical_id: String,
    origin_hint: Option<String>,
    app_kind: AppKind,
    categories: &[String],
    pixel_size: i32,
) -> gtk4::Box {
    let (_, tone_class) = app_kind_icon_and_tone_for_item(app_kind, &canonical_id, categories);
    let size_class = if pixel_size >= 60 {
        "tile-lg"
    } else if pixel_size <= 36 {
        "tile-sm"
    } else {
        "tile-md"
    };
    let box_size = pixel_size;
    let tile = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Center)
        .hexpand(false)
        .vexpand(false)
        .width_request(box_size)
        .height_request(box_size)
        .css_classes(["jx-app-icon-tile", tone_class, size_class])
        .build();

    let img = gtk4::Image::builder()
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .hexpand(true)
        .vexpand(true)
        .build();
    tile.append(&img);

    load_app_icon_into(
        ctx,
        &img,
        local_path,
        canonical_id,
        origin_hint,
        app_kind,
        categories,
        pixel_size,
    );
    tile
}

/// Attach a secondary-click (right-click) context menu popover to any app card or row widget.
pub fn attach_app_context_menu(
    ctx: &Rc<AppContext>,
    widget: &impl IsA<gtk4::Widget>,
    canonical_id: &str,
    display_name: &str,
    on_open: impl Fn(String) + 'static,
) {
    let gesture = gtk4::GestureClick::builder().button(3).build();
    let ctx_w = Rc::downgrade(ctx);
    let id_owned = canonical_id.to_string();
    let name_owned = display_name.to_string();
    let widget_w = widget.downgrade();
    let on_open_rc = Rc::new(on_open);

    gesture.connect_pressed(move |_, _, x, y| {
        let (Some(ctx), Some(anchor)) = (ctx_w.upgrade(), widget_w.upgrade()) else {
            return;
        };

        let pop = gtk4::Popover::builder()
            .has_arrow(true)
            .autohide(true)
            .build();
        pop.add_css_class("jx");
        pop.set_parent(&anchor);
        pop.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));

        let menu_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();

        let hdr = gtk4::Label::builder()
            .label(&name_owned)
            .xalign(0.0)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(4)
            .css_classes(["caption", "dim-label"])
            .build();
        apply_safe_ellipsize(&hdr, 28);
        menu_box.append(&hdr);

        let open_btn = build_context_item("boreal-external-symbolic", "Open Application Details");
        {
            let pop_c = pop.clone();
            let id_c = id_owned.clone();
            let cb = Rc::clone(&on_open_rc);
            open_btn.connect_clicked(move |_| {
                pop_c.popdown();
                cb(id_c.clone());
            });
        }
        menu_box.append(&open_btn);

        let copy_id_btn = build_context_item("boreal-copy-symbolic", "Copy Canonical App ID");
        {
            let pop_c = pop.clone();
            let id_c = id_owned.clone();
            let ctx_c = Rc::clone(&ctx);
            copy_id_btn.connect_clicked(move |_| {
                pop_c.popdown();
                if let Some(disp) = gtk4::gdk::Display::default() {
                    disp.clipboard().set_text(&id_c);
                    ctx_c.toast(&format!("Copied App ID: {id_c}"));
                }
            });
        }
        menu_box.append(&copy_id_btn);

        let copy_cli_btn =
            build_context_item("boreal-terminal-symbolic", "Copy CLI Inspect Command");
        {
            let pop_c = pop.clone();
            let cmd = format!("boreal info {}", id_owned);
            let ctx_c = Rc::clone(&ctx);
            copy_cli_btn.connect_clicked(move |_| {
                pop_c.popdown();
                if let Some(disp) = gtk4::gdk::Display::default() {
                    disp.clipboard().set_text(&cmd);
                    ctx_c.toast(&format!("Copied command: {cmd}"));
                }
            });
        }
        menu_box.append(&copy_cli_btn);

        pop.set_child(Some(&menu_box));
        pop.connect_closed(|p| {
            p.unparent();
        });
        pop.popup();
    });

    widget.add_controller(gesture);
}

fn build_context_item(icon_name: &str, label: &str) -> gtk4::Button {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    row.append(&gtk4::Image::from_icon_name(icon_name));
    row.append(&gtk4::Label::builder().label(label).xalign(0.0).build());
    gtk4::Button::builder()
        .child(&row)
        .css_classes(["flat"])
        .build()
}

/// Build a crisp responsive 3-column storefront card from a [`HomeCardDto`].
pub fn build_home_card(
    ctx: &Rc<AppContext>,
    card: &HomeCardDto,
    on_activate: impl Fn(String) + 'static,
) -> gtk4::Button {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card"])
        .width_request(180)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .vexpand(true)
        .build();

    let icon_tile = build_app_icon_tile(
        ctx,
        card.icon_local_path.clone(),
        card.canonical_id.clone(),
        Some(card.primary_source.clone()),
        card.app_kind,
        &card.categories,
        44,
    );
    top.append(&icon_tile);

    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let title_lbl = gtk4::Label::builder()
        .label(&card.display_name)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    apply_safe_ellipsize(&title_lbl, 16);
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
        .css_classes(["dim-label", "caption"])
        .build();
    apply_safe_ellipsize(&summary_lbl, 20);
    title_col.append(&summary_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&card.canonical_id)
            .xalign(0.0)
            .css_classes(["dim-label", "caption", "jx-mono"])
            .build();
        apply_safe_ellipsize(&id_lbl, 15);
        title_col.append(&id_lbl);
    }

    top.append(&title_col);
    root.append(&top);

    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(card.trust_tier);
    let compact_tier = if card.is_verified {
        "Verified"
    } else {
        tier_txt.split(" · ").next().unwrap_or(tier_txt)
    };
    let tier_pill = build_pill(compact_tier, tier_css, Some(tier_txt));
    tier_pill.set_tooltip_text(Some(tier_txt));
    pills.append(&tier_pill);

    let (src_txt, _) = primary_source_badge(&card.primary_source);
    let src_label = if card.source_count > 1 {
        format!("{src_txt} +{}", card.source_count - 1)
    } else {
        src_txt.to_string()
    };
    pills.append(&build_pill(&src_label, "pill-muted", None));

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
    let on_act_rc = Rc::new(on_activate);
    {
        let cb = Rc::clone(&on_act_rc);
        let id_c = id.clone();
        btn.connect_clicked(move |_| cb(id_c.clone()));
    }
    {
        let cb = Rc::clone(&on_act_rc);
        attach_app_context_menu(
            ctx,
            &btn,
            &card.canonical_id,
            &card.display_name,
            move |cid| {
                cb(cid);
            },
        );
    }
    btn
}

/// Build a 3-column search result card from a [`SearchHit`], including matched binary highlight (`bin: rg`).
pub fn build_search_hit_card(
    ctx: &Rc<AppContext>,
    hit: &SearchHit,
    on_activate: impl Fn(String) + 'static,
) -> gtk4::Button {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["boreal-card"])
        .width_request(180)
        .build();

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .vexpand(true)
        .build();

    let icon_tile = build_app_icon_tile(
        ctx,
        hit.icon_local_path.clone(),
        hit.canonical_id.clone(),
        None,
        hit.app_kind,
        &hit.categories,
        42,
    );
    top.append(&icon_tile);

    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let name_lbl = gtk4::Label::builder()
        .label(&hit.display_name)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    apply_safe_ellipsize(&name_lbl, 16);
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
        .css_classes(["dim-label", "caption"])
        .build();
    apply_safe_ellipsize(&sum_lbl, 20);
    col.append(&sum_lbl);

    if ctx.is_power_mode() {
        let id_lbl = gtk4::Label::builder()
            .label(&hit.canonical_id)
            .xalign(0.0)
            .css_classes(["caption", "dim-label", "jx-mono"])
            .build();
        apply_safe_ellipsize(&id_lbl, 15);
        col.append(&id_lbl);
    }

    top.append(&col);
    root.append(&top);

    // Compact badge row capped cleanly to prevent horizontal blow-out on narrow widths.
    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(5)
        .build();

    let (tier_txt, tier_css, _) = trust_tier_badge(hit.trust_tier);
    let compact_tier = tier_txt.split(" · ").next().unwrap_or(tier_txt);
    let tier_pill = build_pill(compact_tier, tier_css, Some(tier_txt));
    tier_pill.set_tooltip_text(Some(tier_txt));
    pills.append(&tier_pill);

    if let Some(ref bin) = hit.matched_binary {
        let bin_pill = build_pill(
            &format!("bin: {bin}"),
            "pill-accent",
            Some(&format!("Binary {bin}")),
        );
        apply_safe_ellipsize(&bin_pill, 12);
        pills.append(&bin_pill);
    } else {
        let sources = source_mask_labels(hit.source_mask);
        if let Some(first) = sources.first() {
            let label = if sources.len() > 1 {
                format!("{first} +{}", sources.len() - 1)
            } else {
                (*first).to_string()
            };
            let src_pill = build_pill(&label, "pill-muted", None);
            apply_safe_ellipsize(&src_pill, 14);
            pills.append(&src_pill);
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
    let on_act_rc = Rc::new(on_activate);
    {
        let cb = Rc::clone(&on_act_rc);
        let id_c = id.clone();
        btn.connect_clicked(move |_| cb(id_c.clone()));
    }
    {
        let cb = Rc::clone(&on_act_rc);
        attach_app_context_menu(
            ctx,
            &btn,
            &hit.canonical_id,
            &hit.display_name,
            move |cid| {
                cb(cid);
            },
        );
    }
    btn
}
