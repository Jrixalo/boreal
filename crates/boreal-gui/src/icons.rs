// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Custom Boreal & Jrixalo Design System v2.0.1 Vector Icon Theme (`boreal-*-symbolic` + `dev.boreal.Store`).
//!
//! Eliminates reliance on stock GNOME/GTK placeholder icons across COSMIC, KDE, and GNOME by
//! registering Boreal's own cohesive geometric 2px rounded vector icon suite directly with
//! `gtk4::IconTheme` at startup.
//!
//! Every `-symbolic.svg` uses GTK 4's native `class="transparent-fill foreground-stroke"` (and
//! explicit filled accents where appropriate) so GTK4's CSS symbolic color engine recolors
//! icons dynamically across Dark Mode, Light Mode, hover, `:selected`, and `.suggested-action`.

use boreal_core::AppKind;
use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Canonical full-color Boreal application icon (`packaging/desktop/icons/dev.boreal.Store.svg`).
pub const BOREAL_APP_ICON_SVG: &str =
    include_str!("../../../packaging/desktop/icons/dev.boreal.Store.svg");

/// Symbolic Boreal application mark (`packaging/desktop/icons/dev.boreal.Store-symbolic.svg`).
pub const BOREAL_APP_SYMBOLIC_SVG: &str =
    include_str!("../../../packaging/desktop/icons/dev.boreal.Store-symbolic.svg");

/// Full-color flat icon for the official ChatGPT vendor card (green squircle + white knot).
pub const VENDOR_CHATGPT_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">
  <rect x="4" y="4" width="56" height="56" rx="14" fill="#10A37F"/>
  <g fill="none" stroke="#FFFFFF" stroke-width="4" stroke-linecap="round" stroke-linejoin="round">
    <rect x="27.5" y="13" width="9" height="38" rx="4.5"/>
    <rect x="27.5" y="13" width="9" height="38" rx="4.5" transform="rotate(60 32 32)"/>
    <rect x="27.5" y="13" width="9" height="38" rx="4.5" transform="rotate(120 32 32)"/>
  </g>
  <circle cx="32" cy="32" r="4.2" fill="#10A37F"/>
  <circle cx="32" cy="32" r="2.6" fill="#FFFFFF"/>
</svg>"##;

/// Full-color flat icon for the Google Antigravity vendor card (blue squircle + white A).
pub const VENDOR_ANTIGRAVITY_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">
  <rect x="4" y="4" width="56" height="56" rx="14" fill="#1A73E8"/>
  <path d="M18.5 48 L32 16 L45.5 48" fill="none" stroke="#FFFFFF" stroke-width="5.6" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M24.5 37.5 H39.5" stroke="#FFFFFF" stroke-width="5" stroke-linecap="round"/>
  <circle cx="46" cy="18" r="4" fill="#FBBC04"/>
</svg>"##;

/// Helper macro wrapping clean 24x24 geometric 2px rounded vector paths into a GTK 4.24
/// symbolic SVG (`transparent-fill foreground-stroke` ensures GTK4 recolors strokes via CSS `color`,
/// never filling closed loops as solid blobs).
macro_rules! jx_stroke_symbolic {
    ($inner:expr) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24">"##,
            r##"<g fill="none" stroke="#2e3436" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="transparent-fill foreground-stroke">"##,
            $inner,
            r##"</g></svg>"##
        )
    };
}

/// Bespoke 64x64 full-color rounded category artwork container rendered via SVG in GTKIconTheme.
macro_rules! jx_cat_art {
    ($tile_bg:literal, $tile_border:literal, $inner:expr) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">"##,
            r##"<rect x="2" y="2" width="60" height="60" rx="16" fill=""##,
            $tile_bg,
            r##"" stroke=""##,
            $tile_border,
            r##"" stroke-opacity="0.34" stroke-width="1.5"/>"##,
            $inner,
            r##"</svg>"##
        )
    };
}

/// Complete catalog of custom `boreal-*-symbolic` vector icons registered into `GtkIconTheme`.
pub const CUSTOM_SYMBOLIC_ICONS: &[(&str, &str)] = &[
    ("dev.boreal.Store-symbolic", BOREAL_APP_SYMBOLIC_SVG),
    ("boreal-logo-symbolic", BOREAL_APP_SYMBOLIC_SVG),
    // Navigation Rail
    (
        "boreal-explore-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="m16.24 7.76-1.804 5.411a2 2 0 0 1-1.265 1.265L7.76 16.24l1.804-5.411a2 2 0 0 1 1.265-1.265z" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-installed-symbolic",
        jx_stroke_symbolic!(
            r#"<rect x="3" y="3" width="7" height="7" rx="1.6" class="transparent-fill foreground-stroke"/><rect x="14" y="3" width="7" height="7" rx="1.6" class="transparent-fill foreground-stroke"/><rect x="14" y="14" width="7" height="7" rx="1.6" class="transparent-fill foreground-stroke"/><rect x="3" y="14" width="7" height="7" rx="1.6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-updates-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M21 12a9 9 0 0 0-15.36-6.36L3 8" class="transparent-fill foreground-stroke"/><path d="M3 3v5h5" class="transparent-fill foreground-stroke"/><path d="M3 12a9 9 0 0 0 15.36 6.36L21 16" class="transparent-fill foreground-stroke"/><path d="M16 16h5v5" class="transparent-fill foreground-stroke"/><path d="M12 16V8" class="transparent-fill foreground-stroke"/><path d="m9 11 3-3 3 3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-terminal-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="18" height="18" x="3" y="3" rx="3" class="transparent-fill foreground-stroke"/><path d="m7 15 3-3-3-3" class="transparent-fill foreground-stroke"/><path d="M13 15h4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-doctor-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M22 12h-4l-3 7-4-14-3 7H2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-storage-symbolic",
        jx_stroke_symbolic!(
            r#"<ellipse cx="12" cy="5" rx="9" ry="3" class="transparent-fill foreground-stroke"/><path d="M3 5v14a9 3 0 0 0 18 0V5" class="transparent-fill foreground-stroke"/><path d="M3 12a9 3 0 0 0 18 0" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-history-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" class="transparent-fill foreground-stroke"/><path d="M3 3v5h5" class="transparent-fill foreground-stroke"/><path d="M12 7v5l4 2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-blueprint-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z" class="transparent-fill foreground-stroke"/><path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65" class="transparent-fill foreground-stroke"/><path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    // Window Chrome, Menus & Theme
    (
        "boreal-sidebar-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="18" height="18" x="3" y="3" rx="3" class="transparent-fill foreground-stroke"/><path d="M9 3v18" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-back-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m15 18-6-6 6-6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-forward-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m9 18 6-6-6-6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-chevron-right-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m9 18 6-6-6-6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-chevron-down-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m6 9 6 6 6-6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-chevron-up-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m18 15-6-6-6 6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-menu-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M4 6h16" class="transparent-fill foreground-stroke"/><path d="M4 12h16" class="transparent-fill foreground-stroke"/><path d="M4 18h16" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-search-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="11" cy="11" r="7.5" class="transparent-fill foreground-stroke"/><path d="m20.5 20.5-4.15-4.15" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sync-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" class="transparent-fill foreground-stroke"/><path d="M3 3v5h5" class="transparent-fill foreground-stroke"/><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" class="transparent-fill foreground-stroke"/><path d="M16 16h5v5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-settings-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" class="transparent-fill foreground-stroke"/><circle cx="12" cy="12" r="3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sliders-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M21 4h-7" class="transparent-fill foreground-stroke"/><path d="M10 4H3" class="transparent-fill foreground-stroke"/><path d="M21 12h-9" class="transparent-fill foreground-stroke"/><path d="M8 12H3" class="transparent-fill foreground-stroke"/><path d="M21 20h-5" class="transparent-fill foreground-stroke"/><path d="M12 20H3" class="transparent-fill foreground-stroke"/><path d="M14 2v4" class="transparent-fill foreground-stroke"/><path d="M8 10v4" class="transparent-fill foreground-stroke"/><path d="M16 18v4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-shortcuts-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="20" height="14" x="2" y="5" rx="2.5" class="transparent-fill foreground-stroke"/><path d="M6 9h.01" class="transparent-fill foreground-stroke"/><path d="M10 9h.01" class="transparent-fill foreground-stroke"/><path d="M14 9h.01" class="transparent-fill foreground-stroke"/><path d="M18 9h.01" class="transparent-fill foreground-stroke"/><path d="M8 15h8" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sun-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="4" class="transparent-fill foreground-stroke"/><path d="M12 2v2" class="transparent-fill foreground-stroke"/><path d="M12 20v2" class="transparent-fill foreground-stroke"/><path d="m4.93 4.93 1.41 1.41" class="transparent-fill foreground-stroke"/><path d="m17.66 17.66 1.41 1.41" class="transparent-fill foreground-stroke"/><path d="M2 12h2" class="transparent-fill foreground-stroke"/><path d="M20 12h2" class="transparent-fill foreground-stroke"/><path d="m6.34 17.66-1.41 1.41" class="transparent-fill foreground-stroke"/><path d="m19.07 4.93-1.41 1.41" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-moon-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-theme-auto-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="9" class="transparent-fill foreground-stroke"/><path d="M12 3v18" class="transparent-fill foreground-stroke"/><path d="M12 7l5 5" class="transparent-fill foreground-stroke"/><path d="M12 12l6 6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    // Actions & Package Operations
    (
        "boreal-sideload-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l2-1.14" class="transparent-fill foreground-stroke"/><path d="m3.3 7 8.7 5 8.7-5" class="transparent-fill foreground-stroke"/><path d="M12 22V12" class="transparent-fill foreground-stroke"/><path d="M16 19h6" class="transparent-fill foreground-stroke"/><path d="M19 16v6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-package-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z" class="transparent-fill foreground-stroke"/><path d="M12 22V12" class="transparent-fill foreground-stroke"/><path d="m3.3 7 8.7 5 8.7-5" class="transparent-fill foreground-stroke"/><path d="m7.5 4.27 9 5.15" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-fixit-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-featured-symbolic",
        jx_stroke_symbolic!(
            r#"<polygon points="12 2.5 14.9 8.6 21.6 9.5 16.7 14.2 17.9 20.9 12 17.7 6.1 20.9 7.3 14.2 2.4 9.5 9.1 8.6 12 2.5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sparkles-symbolic",
        jx_stroke_symbolic!(
            r#"<polygon points="12 2.5 14.9 8.6 21.6 9.5 16.7 14.2 17.9 20.9 12 17.7 6.1 20.9 7.3 14.2 2.4 9.5 9.1 8.6 12 2.5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-install-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" class="transparent-fill foreground-stroke"/><polyline points="7 10 12 15 17 10" class="transparent-fill foreground-stroke"/><line x1="12" x2="12" y1="15" y2="3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-trash-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M3 6h18" class="transparent-fill foreground-stroke"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" class="transparent-fill foreground-stroke"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2" class="transparent-fill foreground-stroke"/><line x1="10" x2="10" y1="11" y2="17" class="transparent-fill foreground-stroke"/><line x1="14" x2="14" y1="11" y2="17" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-launch-symbolic",
        jx_stroke_symbolic!(
            r#"<polygon points="6 3 20 12 6 21 6 3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-pause-symbolic",
        jx_stroke_symbolic!(
            r#"<rect x="6" y="4" width="4" height="16" rx="1" class="transparent-fill foreground-stroke"/><rect x="14" y="4" width="4" height="16" rx="1" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-close-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M18 6 6 18" class="transparent-fill foreground-stroke"/><path d="m6 6 12 12" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-plus-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M5 12h14" class="transparent-fill foreground-stroke"/><path d="M12 5v14" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-gpu-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="16" height="16" x="4" y="4" rx="2" class="transparent-fill foreground-stroke"/><rect width="6" height="6" x="9" y="9" rx="1" class="transparent-fill foreground-stroke"/><path d="M15 2v2" class="transparent-fill foreground-stroke"/><path d="M15 20v2" class="transparent-fill foreground-stroke"/><path d="M2 15h2" class="transparent-fill foreground-stroke"/><path d="M2 9h2" class="transparent-fill foreground-stroke"/><path d="M20 15h2" class="transparent-fill foreground-stroke"/><path d="M20 9h2" class="transparent-fill foreground-stroke"/><path d="M9 2v2" class="transparent-fill foreground-stroke"/><path d="M9 20v2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-folder-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-external-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M15 3h6v6" class="transparent-fill foreground-stroke"/><path d="M10 14 21 3" class="transparent-fill foreground-stroke"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-copy-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2" class="transparent-fill foreground-stroke"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-filter-symbolic",
        jx_stroke_symbolic!(
            r#"<polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-compare-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="7" height="18" x="3" y="3" rx="1.5" class="transparent-fill foreground-stroke"/><rect width="7" height="18" x="14" y="3" rx="1.5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-snapshot-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z" class="transparent-fill foreground-stroke"/><circle cx="12" cy="13" r="3" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-rollback-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M9 14 4 9l5-5" class="transparent-fill foreground-stroke"/><path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-reboot-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M12 2v10" class="transparent-fill foreground-stroke"/><path d="M18.4 6.6a9 9 0 1 1-12.77.04" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-pin-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2" class="transparent-fill foreground-stroke"/><path d="M7 11V7a5 5 0 0 1 10 0v4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-unpin-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2" class="transparent-fill foreground-stroke"/><path d="M7 11V7a5 5 0 0 1 9.9-1" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    // Trust, Security, Categories & Status
    (
        "boreal-verified-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" class="transparent-fill foreground-stroke"/><path d="m9 12 2 2 4-4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sandbox-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" class="transparent-fill foreground-stroke"/><rect x="9" y="10" width="6" height="5" rx="1" class="transparent-fill foreground-stroke"/><path d="M10 10V8.5a2 2 0 0 1 4 0V10" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-wayland-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="20" height="14" x="2" y="3" rx="2" class="transparent-fill foreground-stroke"/><line x1="8" x2="16" y1="21" y2="21" class="transparent-fill foreground-stroke"/><line x1="12" x2="12" y1="17" y2="21" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-community-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" class="transparent-fill foreground-stroke"/><circle cx="9" cy="7" r="4" class="transparent-fill foreground-stroke"/><path d="M22 21v-2a4 4 0 0 0-3-3.87" class="transparent-fill foreground-stroke"/><path d="M16 3.13a4 4 0 0 1 0 7.75" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-check-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="m9 12 2 2 4-4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-warning-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" class="transparent-fill foreground-stroke"/><path d="M12 9v4" class="transparent-fill foreground-stroke"/><path d="M12 17h.01" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-danger-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="m15 9-6 6" class="transparent-fill foreground-stroke"/><path d="m9 9 6 6" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-info-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="M12 16v-4" class="transparent-fill foreground-stroke"/><path d="M12 8h.01" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-help-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3" class="transparent-fill foreground-stroke"/><path d="M12 17h.01" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-key-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z" class="transparent-fill foreground-stroke"/><circle cx="16.5" cy="7.5" r=".5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-repo-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="20" height="8" x="2" y="2" rx="2" ry="2" class="transparent-fill foreground-stroke"/><rect width="20" height="8" x="2" y="14" rx="2" ry="2" class="transparent-fill foreground-stroke"/><line x1="6" x2="6.01" y1="6" y2="6" class="transparent-fill foreground-stroke"/><line x1="6" x2="6.01" y1="18" y2="18" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-globe-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="12" cy="12" r="10" class="transparent-fill foreground-stroke"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" class="transparent-fill foreground-stroke"/><path d="M2 12h20" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-media-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="20" height="16" x="2" y="4" rx="2.5" class="transparent-fill foreground-stroke"/><polygon points="10 9 15 12 10 15 10 9" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-palette-symbolic",
        jx_stroke_symbolic!(
            r#"<circle cx="13.5" cy="6.5" r=".5" class="transparent-fill foreground-stroke"/><circle cx="17.5" cy="10.5" r=".5" class="transparent-fill foreground-stroke"/><circle cx="8.5" cy="7.5" r=".5" class="transparent-fill foreground-stroke"/><circle cx="6.5" cy="12.5" r=".5" class="transparent-fill foreground-stroke"/><path d="M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2z" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-addon-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M19.439 7.85c-.049.322.059.648.289.878l1.568 1.568c.47.47.706 1.087.706 1.704s-.235 1.233-.706 1.704l-1.611 1.611a.98.98 0 0 1-.837.276c-.47-.07-.802-.48-.968-.925a2.501 2.501 0 1 0-3.214 3.214c.446.166.855.497.925.968a.979.979 0 0 1-.276.837l-1.61 1.61a2.404 2.404 0 0 1-1.705.707 2.402 2.402 0 0 1-1.704-.706l-1.568-1.568a1.026 1.026 0 0 0-.877-.29c-.493.074-.84.504-1.02.968a2.5 2.5 0 1 1-3.237-3.237c.464-.18.894-.527.967-1.02a1.026 1.026 0 0 0-.289-.877l-1.568-1.568A2.402 2.402 0 0 1 1.998 12c0-.617.236-1.234.706-1.704L4.23 8.77c.24-.24.581-.353.917-.303.515.077.877.528 1.073 1.01a2.5 2.5 0 1 0 3.259-3.259c-.482-.196-.933-.558-1.01-1.073-.05-.336.062-.676.303-.917l1.525-1.525A2.402 2.402 0 0 1 12 2c.617 0 1.234.236 1.704.706l1.568 1.568c.23.23.556.338.877.29.493-.074.84-.504 1.02-.968a2.5 2.5 0 1 1 3.237 3.237c-.464.18-.894.527-.967 1.02Z" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-font-symbolic",
        jx_stroke_symbolic!(
            r#"<polyline points="4 7 4 4 20 4 20 7" class="transparent-fill foreground-stroke"/><line x1="9" x2="15" y1="20" y2="20" class="transparent-fill foreground-stroke"/><line x1="12" x2="12" y1="4" y2="20" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-activity-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-doc-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" class="transparent-fill foreground-stroke"/><path d="M14 2v4a2 2 0 0 0 2 2h4" class="transparent-fill foreground-stroke"/><path d="M10 9H8" class="transparent-fill foreground-stroke"/><path d="M16 13H8" class="transparent-fill foreground-stroke"/><path d="M16 17H8" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    // Category & Browse Emblems (taxonomy mirrors boreal_core::CATEGORY_BUCKETS)
    (
        "boreal-cat-games-symbolic",
        jx_stroke_symbolic!(
            r##"<line x1="6" y1="11" x2="10" y2="11" class="transparent-fill foreground-stroke"/><line x1="8" y1="9" x2="8" y2="13" class="transparent-fill foreground-stroke"/><circle cx="15" cy="12" r=".7" fill="#2e3436" class="foreground-fill"/><circle cx="18" cy="10" r=".7" fill="#2e3436" class="foreground-fill"/><path d="M17.32 5H6.68a4 4 0 0 0-3.978 3.59c-.006.052-.01.101-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258-.007-.05-.011-.1-.017-.151A4 4 0 0 0 17.32 5z" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-development-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="m8 8-4 4 4 4" class="transparent-fill foreground-stroke"/><path d="m16 8 4 4-4 4" class="transparent-fill foreground-stroke"/><path d="m13.5 5-3 14" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-graphics-symbolic",
        jx_stroke_symbolic!(
            r##"<rect x="3" y="3" width="18" height="18" rx="3" class="transparent-fill foreground-stroke"/><circle cx="9" cy="9" r="1.5" class="transparent-fill foreground-stroke"/><path d="m21 15-4.5-4.5L7 20" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-audio-video-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="M9 18V5l11-2v12" class="transparent-fill foreground-stroke"/><circle cx="6.5" cy="18" r="2.8" class="transparent-fill foreground-stroke"/><circle cx="17.5" cy="15" r="2.8" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-office-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="M15 3H6a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8Z" class="transparent-fill foreground-stroke"/><path d="M14 3v5h5" class="transparent-fill foreground-stroke"/><path d="M9 12h6" class="transparent-fill foreground-stroke"/><path d="M9 16h6" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-network-symbolic",
        jx_stroke_symbolic!(
            r##"<circle cx="12" cy="12" r="9" class="transparent-fill foreground-stroke"/><path d="M3 12h18" class="transparent-fill foreground-stroke"/><path d="M12 3a14 14 0 0 1 0 18 14 14 0 0 1 0-18Z" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-education-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="m22 10-10-5-10 5 10 5 10-5z" class="transparent-fill foreground-stroke"/><path d="M6 12v5c0 1.7 2.7 3 6 3s6-1.3 6-3v-5" class="transparent-fill foreground-stroke"/><path d="M20 11v5" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-science-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="M9 3h6" class="transparent-fill foreground-stroke"/><path d="M10 3v5.5L4.5 18A2 2 0 0 0 6.3 21h11.4a2 2 0 0 0 1.8-3L14 8.5V3" class="transparent-fill foreground-stroke"/><path d="M7.2 15h9.6" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-system-symbolic",
        jx_stroke_symbolic!(
            r##"<rect x="4" y="4" width="16" height="16" rx="3" class="transparent-fill foreground-stroke"/><rect x="9" y="9" width="6" height="6" rx="1" class="transparent-fill foreground-stroke"/><path d="M9 2v2M15 2v2M9 20v2M15 20v2M2 9h2M2 15h2M20 9h2M20 15h2" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-fonts-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="M4 20 9.5 4h1L16 20" class="transparent-fill foreground-stroke"/><path d="M6 14.5h8" class="transparent-fill foreground-stroke"/><path d="M19.5 11v9" class="transparent-fill foreground-stroke"/><path d="M17.5 15.5a2 2.5 0 1 1 0 4.5" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-addons-symbolic",
        jx_stroke_symbolic!(
            r##"<path d="M12 2.5 4.5 6.8v8.4L12 19.5l7.5-4.3V6.8Z" class="transparent-fill foreground-stroke"/><path d="M4.5 6.8 12 11l7.5-4.2" class="transparent-fill foreground-stroke"/><path d="M12 11v8.5" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-grid-symbolic",
        jx_stroke_symbolic!(
            r#"<rect width="7" height="7" x="3" y="3" rx="1.5" class="transparent-fill foreground-stroke"/><rect width="7" height="7" x="14" y="3" rx="1.5" class="transparent-fill foreground-stroke"/><rect width="7" height="7" x="14" y="14" rx="1.5" class="transparent-fill foreground-stroke"/><rect x="3" y="14" width="7" height="7" rx="1.5" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-library-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" class="transparent-fill foreground-stroke"/><path d="M14 2v4a2 2 0 0 0 2 2h4" class="transparent-fill foreground-stroke"/><path d="M4 6v14a2 2 0 0 0 2 2h2" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
];

/// Generate Dark (`#282528`) or Light (`#F4ECEA`) category illustration SVG sharing clean geometry.
macro_rules! cat_art_dark {
    ($id:literal, $inner:expr) => {
        (
            concat!("boreal-art-", $id, "-dark"),
            jx_cat_art!("#282528", "#6F6B66", $inner),
        )
    };
}

macro_rules! cat_art_light {
    ($id:literal, $inner:expr) => {
        (
            concat!("boreal-art-", $id, "-light"),
            jx_cat_art!("#F4ECEA", "#8F8F90", $inner),
        )
    };
}

macro_rules! cat_svg_games {
    ($body:literal, $stroke:literal, $coral:literal, $gold:literal, $sky:literal) => {
        concat!(
            r##"<rect x="19" y="15" width="9" height="4" rx="2" fill=""##, $coral, r##"" fill-opacity="0.75"/>"##,
            r##"<rect x="36" y="15" width="9" height="4" rx="2" fill=""##, $sky, r##"" fill-opacity="0.75"/>"##,
            r##"<path d="M21 20h22c6.2 0 10.6 4.8 11.4 11l1 8.4c.5 4.2-2.7 7.6-6.5 7.6-2.2 0-4.1-1-5.4-2.8l-2.4-3.3a3.5 3.5 0 0 0-2.8-1.4H25.7a3.5 3.5 0 0 0-2.8 1.4l-2.4 3.3C19.2 46 17.3 47 15.1 47c-3.8 0-7-3.4-6.5-7.6l1-8.4C10.4 24.8 14.8 20 21 20Z" fill=""##, $body, r##"" stroke=""##, $stroke, r##"" stroke-width="2.2" stroke-linejoin="round"/>"##,
            r##"<rect x="19" y="26.5" width="3" height="9" rx="1.2" fill=""##, $stroke, r##""/>"##,
            r##"<rect x="16" y="29.5" width="9" height="3" rx="1.2" fill=""##, $stroke, r##""/>"##,
            r##"<circle cx="43.5" cy="27.5" r="2.2" fill=""##, $coral, r##""/>"##,
            r##"<circle cx="47.5" cy="31.5" r="2.2" fill=""##, $gold, r##""/>"##,
            r##"<circle cx="39.5" cy="31.5" r="2.2" fill=""##, $sky, r##""/>"##,
            r##"<circle cx="43.5" cy="35.5" r="2.2" fill=""##, $coral, r##""/>"##,
            r##"<rect x="29" y="30" width="6" height="2.6" rx="1.3" fill=""##, $stroke, r##"" fill-opacity="0.45"/>"##
        )
    };
}

macro_rules! cat_svg_dev {
    ($panel:literal, $bar:literal, $stroke:literal, $coral:literal, $gold:literal, $mint:literal, $sky:literal) => {
        concat!(
            r##"<rect x="10" y="13" width="44" height="38" rx="8" fill=""##,
            $panel,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="2"/>"##,
            r##"<path d="M10 22h44" stroke=""##,
            $stroke,
            r##"" stroke-opacity="0.3" stroke-width="1.6"/>"##,
            r##"<circle cx="16" cy="17.5" r="1.8" fill=""##,
            $coral,
            r##""/>"##,
            r##"<circle cx="22" cy="17.5" r="1.8" fill=""##,
            $gold,
            r##""/>"##,
            r##"<circle cx="28" cy="17.5" r="1.8" fill=""##,
            $mint,
            r##""/>"##,
            r##"<path d="M23 30l-5.5 5.5L23 41" fill="none" stroke=""##,
            $coral,
            r##"" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>"##,
            r##"<path d="M41 30l5.5 5.5L41 41" fill="none" stroke=""##,
            $sky,
            r##"" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>"##,
            r##"<path d="M34.5 27.5L29.5 43.5" fill="none" stroke=""##,
            $mint,
            r##"" stroke-width="2.4" stroke-linecap="round"/>"##,
            r##"<rect x="35" y="16" width="13" height="3" rx="1.5" fill=""##,
            $bar,
            r##"" fill-opacity="0.35"/>"##
        )
    };
}

macro_rules! cat_svg_graphics {
    ($panel:literal, $stroke:literal, $coral:literal, $gold:literal, $mint:literal, $sky:literal) => {
        concat!(
            r##"<rect x="10" y="13" width="36" height="30" rx="6" fill=""##,
            $panel,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="2"/>"##,
            r##"<path d="M12 40l10-12 8 8 6-6 8 10Z" fill=""##,
            $mint,
            r##"" fill-opacity="0.8"/>"##,
            r##"<circle cx="21" cy="22" r="3.5" fill=""##,
            $gold,
            r##""/>"##,
            r##"<path d="M22 49c5-12 18-16 28-14" fill="none" stroke=""##,
            $coral,
            r##"" stroke-width="2.4" stroke-linecap="round"/>"##,
            r##"<rect x="19" y="46" width="6" height="6" rx="1.5" fill=""##,
            $coral,
            r##""/>"##,
            r##"<rect x="46" y="32" width="6" height="6" rx="1.5" fill=""##,
            $sky,
            r##""/>"##,
            r##"<circle cx="38" cy="20" r="8" fill=""##,
            $coral,
            r##"" fill-opacity="0.9"/>"##,
            r##"<circle cx="46" cy="26" r="7" fill=""##,
            $sky,
            r##"" fill-opacity="0.9"/>"##
        )
    };
}

macro_rules! cat_svg_av {
    ($panel:literal, $stroke:literal, $coral:literal, $gold:literal, $sky:literal) => {
        concat!(
            r##"<rect x="9" y="14" width="38" height="30" rx="7" fill=""##,
            $panel,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="2"/>"##,
            r##"<rect x="15" y="29" width="4.2" height="9" rx="2" fill=""##,
            $sky,
            r##""/>"##,
            r##"<rect x="22" y="22" width="4.2" height="16" rx="2" fill=""##,
            $coral,
            r##""/>"##,
            r##"<rect x="29" y="25" width="4.2" height="13" rx="2" fill=""##,
            $gold,
            r##""/>"##,
            r##"<rect x="36" y="20" width="4.2" height="18" rx="2" fill=""##,
            $coral,
            r##""/>"##,
            r##"<circle cx="45" cy="42" r="10.5" fill=""##,
            $coral,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="1.8"/>"##,
            r##"<polygon points="42.2,37.2 50,42 42.2,46.8" fill="#FFFFFF"/>"##
        )
    };
}

macro_rules! cat_svg_office {
    ($back:literal, $front:literal, $stroke:literal, $coral:literal, $mint:literal) => {
        concat!(
            r##"<rect x="19" y="11" width="30" height="38" rx="5" fill=""##, $back, r##"" stroke=""##, $stroke, r##"" stroke-opacity="0.45" stroke-width="1.8"/>"##,
            r##"<path d="M15 16h22l8 8v26a4 4 0 0 1-4 4H15a4 4 0 0 1-4-4V20a4 4 0 0 1 4-4Z" fill=""##, $front, r##"" stroke=""##, $stroke, r##"" stroke-width="2"/>"##,
            r##"<path d="M37 16v8h8" fill="none" stroke=""##, $stroke, r##"" stroke-width="1.8" stroke-linejoin="round"/>"##,
            r##"<path d="M18 16h6v13l-3-2.5-3 2.5V16Z" fill=""##, $coral, r##""/>"##,
            r##"<rect x="17" y="34" width="22" height="3" rx="1.5" fill=""##, $stroke, r##"" fill-opacity="0.5"/>"##,
            r##"<rect x="17" y="40" width="16" height="3" rx="1.5" fill=""##, $mint, r##""/>"##,
            r##"<rect x="17" y="46" width="12" height="3" rx="1.5" fill=""##, $stroke, r##"" fill-opacity="0.35"/>"##
        )
    };
}

macro_rules! cat_svg_network {
    ($fill:literal, $stroke:literal, $coral:literal, $gold:literal, $sky:literal) => {
        concat!(
            r##"<circle cx="32" cy="32" r="18" fill=""##,
            $fill,
            r##"" stroke=""##,
            $sky,
            r##"" stroke-width="2.2"/>"##,
            r##"<ellipse cx="32" cy="32" rx="8.5" ry="18" fill="none" stroke=""##,
            $sky,
            r##"" stroke-width="1.8" stroke-opacity="0.78"/>"##,
            r##"<path d="M14.5 28h35M14.5 36h35" stroke=""##,
            $sky,
            r##"" stroke-width="1.6" stroke-opacity="0.65"/>"##,
            r##"<path d="M13 42c11 4 27-2 38-20" fill="none" stroke=""##,
            $coral,
            r##"" stroke-width="2.4" stroke-linecap="round"/>"##,
            r##"<circle cx="46" cy="24" r="4" fill=""##,
            $coral,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="1.4"/>"##,
            r##"<circle cx="20" cy="40" r="3" fill=""##,
            $gold,
            r##""/>"##
        )
    };
}

macro_rules! cat_svg_education {
    ($page:literal, $stroke:literal, $coral:literal, $gold:literal, $mint:literal) => {
        concat!(
            r##"<path d="M32 23c-6-4-13-5-19-3v24c6-2 13-1 19 3 6-4 13-5 19-3V20c-6-2-13-1-19 3Z" fill=""##, $page, r##"" stroke=""##, $stroke, r##"" stroke-width="2" stroke-linejoin="round"/>"##,
            r##"<path d="M32 23v24" stroke=""##, $stroke, r##"" stroke-width="2"/>"##,
            r##"<path d="M18 28h8M18 34h8M38 28h8M38 34h6" stroke=""##, $stroke, r##"" stroke-opacity="0.45" stroke-width="2" stroke-linecap="round"/>"##,
            r##"<polygon points="32,10 47,16.5 32,23 17,16.5" fill=""##, $coral, r##"" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<circle cx="45" cy="22" r="2.2" fill=""##, $gold, r##""/>"##,
            r##"<path d="M45 17.5v3.5" stroke=""##, $gold, r##"" stroke-width="2" stroke-linecap="round"/>"##,
            r##"<rect x="37" y="38" width="8" height="3" rx="1.5" fill=""##, $mint, r##""/>"##
        )
    };
}

macro_rules! cat_svg_science {
    ($glass:literal, $stroke:literal, $coral:literal, $mint:literal, $sky:literal) => {
        concat!(
            r##"<ellipse cx="32" cy="36" rx="21" ry="8" transform="rotate(-24 32 36)" fill="none" stroke=""##, $sky, r##"" stroke-opacity="0.7" stroke-width="1.8"/>"##,
            r##"<path d="M26 13h12M28 13v10.5L16.8 43.2A4.5 4.5 0 0 0 20.8 50h22.4a4.5 4.5 0 0 0 4-6.8L36 23.5V13" fill=""##, $glass, r##"" stroke=""##, $stroke, r##"" stroke-width="2.1" stroke-linejoin="round" stroke-linecap="round"/>"##,
            r##"<path d="M20.5 38h23l2.6 5.2A3 3 0 0 1 43.4 48H20.6a3 3 0 0 1-2.7-4.8Z" fill=""##, $mint, r##"" fill-opacity="0.88"/>"##,
            r##"<circle cx="29" cy="43" r="2.2" fill="#FFFFFF" fill-opacity="0.7"/>"##,
            r##"<circle cx="37" cy="41.5" r="1.5" fill="#FFFFFF" fill-opacity="0.8"/>"##,
            r##"<circle cx="49" cy="24" r="3.4" fill=""##, $coral, r##""/>"##
        )
    };
}

macro_rules! cat_svg_system {
    ($panel:literal, $stroke:literal, $coral:literal, $gold:literal, $mint:literal) => {
        concat!(
            r##"<rect x="12" y="12" width="40" height="40" rx="10" fill=""##,
            $panel,
            r##"" stroke=""##,
            $stroke,
            r##"" stroke-width="2"/>"##,
            r##"<circle cx="20" cy="20" r="2.5" fill=""##,
            $mint,
            r##""/>"##,
            r##"<rect x="27" y="18.5" width="17" height="3" rx="1.5" fill=""##,
            $stroke,
            r##"" fill-opacity="0.45"/>"##,
            r##"<path d="M19 31h26" stroke=""##,
            $stroke,
            r##"" stroke-width="2.2" stroke-linecap="round" stroke-opacity="0.35"/>"##,
            r##"<path d="M19 31h16" stroke=""##,
            $coral,
            r##"" stroke-width="2.6" stroke-linecap="round"/>"##,
            r##"<circle cx="35" cy="31" r="4.2" fill=""##,
            $coral,
            r##"" stroke=""##,
            $panel,
            r##"" stroke-width="1.6"/>"##,
            r##"<path d="M19 42h26" stroke=""##,
            $stroke,
            r##"" stroke-width="2.2" stroke-linecap="round" stroke-opacity="0.35"/>"##,
            r##"<path d="M19 42h9" stroke=""##,
            $gold,
            r##"" stroke-width="2.6" stroke-linecap="round"/>"##,
            r##"<circle cx="28" cy="42" r="4.2" fill=""##,
            $gold,
            r##"" stroke=""##,
            $panel,
            r##"" stroke-width="1.6"/>"##
        )
    };
}

macro_rules! cat_svg_fonts {
    ($card:literal, $ink:literal, $coral:literal, $gold:literal) => {
        concat!(
            r##"<rect x="10" y="12" width="44" height="40" rx="8" fill=""##,
            $card,
            r##"" stroke=""##,
            $ink,
            r##"" stroke-opacity="0.22" stroke-width="1.6"/>"##,
            r##"<line x1="12" y1="21" x2="52" y2="21" stroke=""##,
            $gold,
            r##"" stroke-opacity="0.45" stroke-width="1.2" stroke-dasharray="3 2"/>"##,
            r##"<line x1="12" y1="43" x2="52" y2="43" stroke=""##,
            $coral,
            r##"" stroke-opacity="0.55" stroke-width="1.4"/>"##,
            r##"<path d="M17 43L23.5 21h2.6L32.6 43M19.4 36h10.8" fill="none" stroke=""##,
            $ink,
            r##"" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>"##,
            r##"<circle cx="42" cy="36.5" r="5.5" fill="none" stroke=""##,
            $coral,
            r##"" stroke-width="2.8"/>"##,
            r##"<path d="M47.5 31v13a4 4 0 0 1-4 4h-2" fill="none" stroke=""##,
            $coral,
            r##"" stroke-width="2.8" stroke-linecap="round"/>"##
        )
    };
}

macro_rules! cat_svg_addons {
    ($block1:literal, $block2:literal, $stroke:literal, $coral:literal, $mint:literal) => {
        concat!(
            r##"<polygon points="22,31 32,36.5 32,48.5 22,43" fill=""##, $block1, r##"" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<polygon points="42,31 32,36.5 32,48.5 42,43" fill=""##, $block2, r##"" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<polygon points="32,25.5 42,31 32,36.5 22,31" fill=""##, $mint, r##"" fill-opacity="0.85" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<polygon points="23,16.5 32,21.5 32,31 23,26" fill=""##, $coral, r##"" fill-opacity="0.85" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<polygon points="41,16.5 32,21.5 32,31 41,26" fill=""##, $coral, r##"" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<polygon points="32,11.5 41,16.5 32,21.5 23,16.5" fill="#FFF3DF" fill-opacity="0.92" stroke=""##, $stroke, r##"" stroke-width="1.6" stroke-linejoin="round"/>"##
        )
    };
}

/// Rich full-color Dark & Light SVG artworks materialized alongside custom symbolic icons.
pub const CUSTOM_COLOR_ARTWORKS: &[(&str, &str)] = &[
    cat_art_dark!(
        "games",
        cat_svg_games!("#1E1C1F", "#FFF3DF", "#FF7055", "#F9C86B", "#9DCAFF")
    ),
    cat_art_light!(
        "games",
        cat_svg_games!("#FFFFFF", "#242122", "#C93D24", "#B86E00", "#1A5AA8")
    ),
    cat_art_dark!(
        "development",
        cat_svg_dev!(
            "#1B191C", "#FFF3DF", "#958F86", "#FF7055", "#F9C86B", "#79DFAC", "#9DCAFF"
        )
    ),
    cat_art_light!(
        "development",
        cat_svg_dev!(
            "#FFFFFF", "#242122", "#525253", "#C93D24", "#B86E00", "#126642", "#14559D"
        )
    ),
    cat_art_dark!(
        "graphics",
        cat_svg_graphics!(
            "#1E1C1F", "#FFF3DF", "#FF7055", "#F9C86B", "#79DFAC", "#9DCAFF"
        )
    ),
    cat_art_light!(
        "graphics",
        cat_svg_graphics!(
            "#FFFFFF", "#242122", "#C93D24", "#B86E00", "#126642", "#14559D"
        )
    ),
    cat_art_dark!(
        "audio-video",
        cat_svg_av!("#1B191C", "#FFF3DF", "#FF7055", "#F9C86B", "#9DCAFF")
    ),
    cat_art_light!(
        "audio-video",
        cat_svg_av!("#FFFFFF", "#242122", "#C93D24", "#B86E00", "#14559D")
    ),
    cat_art_dark!(
        "office",
        cat_svg_office!("#353134", "#1E1C1F", "#FFF3DF", "#FF7055", "#79DFAC")
    ),
    cat_art_light!(
        "office",
        cat_svg_office!("#EAE1DF", "#FFFFFF", "#242122", "#C93D24", "#126642")
    ),
    cat_art_dark!(
        "network",
        cat_svg_network!("#1A2433", "#FFF3DF", "#FF7055", "#F9C86B", "#9DCAFF")
    ),
    cat_art_light!(
        "network",
        cat_svg_network!("#E6EFFA", "#242122", "#C93D24", "#B86E00", "#14559D")
    ),
    cat_art_dark!(
        "education",
        cat_svg_education!("#1E1C1F", "#FFF3DF", "#FF7055", "#F9C86B", "#79DFAC")
    ),
    cat_art_light!(
        "education",
        cat_svg_education!("#FFFFFF", "#242122", "#C93D24", "#B86E00", "#126642")
    ),
    cat_art_dark!(
        "science",
        cat_svg_science!("#1C2229", "#FFF3DF", "#FF7055", "#79DFAC", "#9DCAFF")
    ),
    cat_art_light!(
        "science",
        cat_svg_science!("#FFFFFF", "#242122", "#C93D24", "#126642", "#14559D")
    ),
    cat_art_dark!(
        "system",
        cat_svg_system!("#1B191C", "#FFF3DF", "#FF7055", "#F9C86B", "#79DFAC")
    ),
    cat_art_light!(
        "system",
        cat_svg_system!("#FFFFFF", "#242122", "#C93D24", "#B86E00", "#126642")
    ),
    cat_art_dark!(
        "fonts",
        cat_svg_fonts!("#1B191C", "#FFF3DF", "#FF7055", "#F9C86B")
    ),
    cat_art_light!(
        "fonts",
        cat_svg_fonts!("#FFFFFF", "#242122", "#C93D24", "#B86E00")
    ),
    cat_art_dark!(
        "addons",
        cat_svg_addons!("#232024", "#353136", "#FFF3DF", "#FF7055", "#79DFAC")
    ),
    cat_art_light!(
        "addons",
        cat_svg_addons!("#EAE1DF", "#FFFFFF", "#242122", "#C93D24", "#126642")
    ),
];

/// Full-color icons for official vendor apps, registered under their canonical IDs so
/// `build_app_icon_tile` picks them up directly from `GtkIconTheme`.
pub const CUSTOM_VENDOR_APP_ICONS: &[(&str, &str)] = &[
    ("com.openai.ChatGPT", VENDOR_CHATGPT_ICON_SVG),
    ("com.google.Antigravity", VENDOR_ANTIGRAVITY_ICON_SVG),
];

const ICON_BUNDLE_SENTINEL: &str = "boreal-icons-v7.ready";

/// Materialize Boreal's custom vector icon suite into `$XDG_RUNTIME_DIR/boreal-icons-v2/hicolor/`
/// (once per session on tmpfs; `<0.05 ms` stat check thereafter) and register it with
/// `gtk4::IconTheme` + set `dev.boreal.Store` as the default GTK window icon.
pub fn install_custom_icons(display: &gdk::Display) {
    let base_dir = icon_bundle_root();
    if ensure_icons_materialized(&base_dir).is_ok() {
        let icon_theme = gtk4::IconTheme::for_display(display);
        icon_theme.add_search_path(&base_dir);
        gtk4::Window::set_default_icon_name("dev.boreal.Store");
    }
}

fn icon_bundle_root() -> PathBuf {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime_dir.trim().is_empty()
    {
        return PathBuf::from(runtime_dir).join("boreal-ui-icons-v2");
    }
    std::env::temp_dir().join(format!("boreal-ui-icons-v2-{}", nix_like_uid()))
}

fn nix_like_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|m| {
            use std::os::unix::fs::MetadataExt;
            m.uid()
        })
        .unwrap_or(1000)
}

fn ensure_icons_materialized(base_dir: &std::path::Path) -> std::io::Result<()> {
    let sentinel = base_dir.join(ICON_BUNDLE_SENTINEL);
    if sentinel.is_file() {
        return Ok(());
    }

    let apps_dir = base_dir.join("hicolor/scalable/apps");
    let actions_dir = base_dir.join("hicolor/scalable/actions");
    std::fs::create_dir_all(&apps_dir)?;
    std::fs::create_dir_all(&actions_dir)?;

    std::fs::write(apps_dir.join("dev.boreal.Store.svg"), BOREAL_APP_ICON_SVG)?;
    std::fs::write(
        apps_dir.join("dev.boreal.Store-symbolic.svg"),
        BOREAL_APP_SYMBOLIC_SVG,
    )?;
    for (name, svg) in CUSTOM_VENDOR_APP_ICONS {
        std::fs::write(apps_dir.join(format!("{name}.svg")), svg)?;
    }

    for (name, svg) in CUSTOM_SYMBOLIC_ICONS {
        std::fs::write(actions_dir.join(format!("{name}.svg")), svg)?;
    }

    for (name, svg) in CUSTOM_COLOR_ARTWORKS {
        std::fs::write(actions_dir.join(format!("{name}.svg")), svg)?;
    }

    std::fs::write(sentinel, b"ok\n")?;
    Ok(())
}

/// Map legacy or curated YAML icon names onto Boreal's cohesive custom vector icon set.
pub fn normalize_curated_icon(raw: Option<&str>) -> &'static str {
    let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "boreal-featured-symbolic";
    };
    match name {
        "boreal-featured-symbolic" | "starred-symbolic" => "boreal-featured-symbolic",
        "boreal-sparkles-symbolic" => "boreal-sparkles-symbolic",
        "boreal-verified-symbolic" | "fedora-logo-icon" | "emblem-ok-symbolic" => {
            "boreal-verified-symbolic"
        }
        "boreal-palette-symbolic" | "applications-graphics-symbolic" => "boreal-palette-symbolic",
        "boreal-terminal-symbolic"
        | "applications-engineering-symbolic"
        | "utilities-terminal-symbolic" => "boreal-terminal-symbolic",
        "boreal-sandbox-symbolic" | "security-high-symbolic" => "boreal-sandbox-symbolic",
        _ => "boreal-explore-symbolic",
    }
}

/// Full-color SVG icon name registered in GtkIconTheme for a category showcase tile.
pub fn category_artwork_icon_name(bucket_id: &str, dark: bool) -> &'static str {
    let suffix = if dark { "dark" } else { "light" };
    match (bucket_id, suffix) {
        ("games", "dark") => "boreal-art-games-dark",
        ("games", "light") => "boreal-art-games-light",
        ("development", "dark") => "boreal-art-development-dark",
        ("development", "light") => "boreal-art-development-light",
        ("graphics", "dark") => "boreal-art-graphics-dark",
        ("graphics", "light") => "boreal-art-graphics-light",
        ("audio-video", "dark") => "boreal-art-audio-video-dark",
        ("audio-video", "light") => "boreal-art-audio-video-light",
        ("office", "dark") => "boreal-art-office-dark",
        ("office", "light") => "boreal-art-office-light",
        ("network", "dark") => "boreal-art-network-dark",
        ("network", "light") => "boreal-art-network-light",
        ("education", "dark") => "boreal-art-education-dark",
        ("education", "light") => "boreal-art-education-light",
        ("science", "dark") => "boreal-art-science-dark",
        ("science", "light") => "boreal-art-science-light",
        ("system", "dark") => "boreal-art-system-dark",
        ("system", "light") => "boreal-art-system-light",
        ("fonts", "dark") => "boreal-art-fonts-dark",
        ("fonts", "light") => "boreal-art-fonts-light",
        ("addons", "dark") => "boreal-art-addons-dark",
        ("addons", "light") => "boreal-art-addons-light",
        _ => "dev.boreal.Store",
    }
}

/// Build an auto-theme-updating custom SVG artwork widget (`pixel_size x pixel_size`) for a category bucket.
pub fn build_category_artwork_image(bucket_id: &str, pixel_size: i32) -> gtk4::Image {
    let sm = adw::StyleManager::default();
    let img = gtk4::Image::builder()
        .icon_name(category_artwork_icon_name(bucket_id, sm.is_dark()))
        .pixel_size(pixel_size)
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Center)
        .build();

    let bucket = bucket_id.to_string();
    let img_weak = img.downgrade();
    let handler_id = sm.connect_dark_notify(move |mgr| {
        if let Some(live) = img_weak.upgrade() {
            live.set_icon_name(Some(category_artwork_icon_name(&bucket, mgr.is_dark())));
        }
    });
    let id_cell = Rc::new(RefCell::new(Some(handler_id)));
    img.connect_destroy(move |_| {
        if let Some(id) = id_cell.borrow_mut().take() {
            adw::StyleManager::default().disconnect(id);
        }
    });
    img
}

/// Category-specific `(custom_icon_name, tile_tone_css_class)` for app icon tiles before/without
/// a decoded raster AppStream icon.
#[allow(dead_code)]
pub fn app_kind_icon_and_tone(kind: AppKind) -> (&'static str, &'static str) {
    app_kind_icon_and_tone_for_categories(kind, &[])
}

/// Like [`app_kind_icon_and_tone`] but prefers the emblem of the app's first recognised
/// browse bucket (games, development, graphics…) so tiles without raster icons still
/// read as their category instead of a generic package glyph.
pub fn app_kind_icon_and_tone_for_categories(
    kind: AppKind,
    categories: &[String],
) -> (&'static str, &'static str) {
    app_kind_icon_and_tone_for_item(kind, "", categories)
}

/// Item-aware fallback icon + tone so RPM language packs, browser extensions, and
/// subpackages are not mislabeled with a bright CLI terminal icon.
pub fn app_kind_icon_and_tone_for_item(
    kind: AppKind,
    canonical_id: &str,
    categories: &[String],
) -> (&'static str, &'static str) {
    let lower_id = canonical_id.to_ascii_lowercase();
    if lower_id.contains("openai") || lower_id.contains("chatgpt") {
        return ("boreal-sparkles-symbolic", "tile-tone-accent");
    }
    if lower_id.contains("antigravity") {
        return ("boreal-cat-development-symbolic", "tile-tone-info");
    }
    if lower_id.contains("langpack") || lower_id.contains("-l10n") || lower_id.contains("-i18n") {
        return ("boreal-globe-symbolic", "tile-tone-info");
    }
    if lower_id.contains("browserpass")
        || lower_id.contains("-extension")
        || lower_id.contains("-plugin")
    {
        return ("boreal-cat-addons-symbolic", "tile-tone-success");
    }
    match kind {
        AppKind::CliCurated => ("boreal-terminal-symbolic", "tile-tone-accent"),
        AppKind::CliTool | AppKind::Console => {
            if !lower_id.is_empty()
                && (lower_id.starts_with("rpm:")
                    && (lower_id.ends_with("-doc") || lower_id.ends_with("-docs")))
            {
                ("boreal-doc-symbolic", "tile-tone-neutral")
            } else {
                ("boreal-terminal-symbolic", "tile-tone-accent")
            }
        }
        AppKind::Font => ("boreal-cat-fonts-symbolic", "tile-tone-info"),
        AppKind::Addon | AppKind::ShellExtension => {
            ("boreal-cat-addons-symbolic", "tile-tone-success")
        }
        AppKind::Desktop => {
            for cat in categories {
                if let Some(bucket) = boreal_core::bucket_for_category(cat) {
                    return (
                        category_bucket_icon(bucket.id),
                        category_bucket_tone(bucket.id),
                    );
                }
            }
            ("boreal-package-symbolic", "tile-tone-neutral")
        }
        _ => ("boreal-package-symbolic", "tile-tone-neutral"),
    }
}

/// Custom symbolic icon name for a category bucket id (see `boreal_core::CATEGORY_BUCKETS`).
pub fn category_bucket_icon(bucket_id: &str) -> &'static str {
    match bucket_id {
        "games" => "boreal-cat-games-symbolic",
        "development" => "boreal-cat-development-symbolic",
        "graphics" => "boreal-cat-graphics-symbolic",
        "audio-video" => "boreal-cat-audio-video-symbolic",
        "office" => "boreal-cat-office-symbolic",
        "network" => "boreal-cat-network-symbolic",
        "education" => "boreal-cat-education-symbolic",
        "science" => "boreal-cat-science-symbolic",
        "system" => "boreal-cat-system-symbolic",
        "fonts" => "boreal-cat-fonts-symbolic",
        "addons" => "boreal-cat-addons-symbolic",
        _ => "boreal-grid-symbolic",
    }
}

/// Resolve a vendor app canonical ID to its registered full-color icon (or sparkles fallback).
pub fn vendor_app_icon_name(canonical_id: &str) -> &'static str {
    CUSTOM_VENDOR_APP_ICONS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(canonical_id))
        .map(|(name, _)| *name)
        .unwrap_or("boreal-sparkles-symbolic")
}

/// Tile tone CSS class for a category bucket id.
pub fn category_bucket_tone(bucket_id: &str) -> &'static str {
    match bucket_id {
        "games" => "tile-tone-accent",
        "development" => "tile-tone-info",
        "graphics" => "tile-tone-success",
        "audio-video" => "tile-tone-accent",
        "office" => "tile-tone-neutral",
        "network" => "tile-tone-info",
        "education" => "tile-tone-success",
        "science" => "tile-tone-info",
        "system" => "tile-tone-neutral",
        "fonts" => "tile-tone-success",
        "addons" => "tile-tone-success",
        _ => "tile-tone-neutral",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_custom_svgs_are_well_formed_and_materialize_cleanly() {
        assert!(BOREAL_APP_ICON_SVG.contains("<svg"));
        assert!(BOREAL_APP_ICON_SVG.contains("</svg>"));
        assert!(CUSTOM_SYMBOLIC_ICONS.len() >= 40);
        assert_eq!(CUSTOM_COLOR_ARTWORKS.len(), 22);
        assert_eq!(CUSTOM_VENDOR_APP_ICONS.len(), 2);
        for (name, svg) in CUSTOM_VENDOR_APP_ICONS {
            assert!(
                svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"),
                "vendor icon '{name}' is not a valid SVG document"
            );
        }

        for (name, svg) in CUSTOM_SYMBOLIC_ICONS {
            assert!(
                name.ends_with("-symbolic"),
                "symbolic icon '{name}' must end with -symbolic"
            );
            assert!(
                svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"),
                "icon '{name}' is not a valid SVG document"
            );
        }

        for (name, svg) in CUSTOM_COLOR_ARTWORKS {
            assert!(
                !name.ends_with("-symbolic"),
                "color artwork '{name}' must not end with -symbolic"
            );
            assert!(
                svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"),
                "artwork '{name}' is not a valid SVG document"
            );
        }

        let tmp = std::env::temp_dir().join(format!("boreal-icons-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        ensure_icons_materialized(&tmp).expect("materialize custom icons");
        assert!(
            tmp.join("hicolor/scalable/apps/dev.boreal.Store.svg")
                .is_file()
        );
        assert!(
            tmp.join("hicolor/scalable/actions/boreal-explore-symbolic.svg")
                .is_file()
        );
        assert!(
            tmp.join("hicolor/scalable/actions/boreal-art-games-dark.svg")
                .is_file()
        );
        assert!(
            tmp.join("hicolor/scalable/apps/com.openai.ChatGPT.svg")
                .is_file()
        );
        assert!(
            tmp.join("hicolor/scalable/apps/com.google.Antigravity.svg")
                .is_file()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
