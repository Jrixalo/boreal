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
use std::path::PathBuf;

/// Canonical full-color Boreal application icon (`packaging/desktop/icons/dev.boreal.Store.svg`).
pub const BOREAL_APP_ICON_SVG: &str =
    include_str!("../../../packaging/desktop/icons/dev.boreal.Store.svg");

/// Symbolic Boreal application mark (`packaging/desktop/icons/dev.boreal.Store-symbolic.svg`).
pub const BOREAL_APP_SYMBOLIC_SVG: &str =
    include_str!("../../../packaging/desktop/icons/dev.boreal.Store-symbolic.svg");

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

/// Multi-part filled emblem: a soft translucent ground disc + a bold stroke glyph on top.
/// The ground uses `foreground-fill` at low opacity so the category tone shows through.
macro_rules! jx_emblem_symbolic {
    ($inner:expr) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">"##,
            r##"<circle cx="12" cy="12" r="10" fill-opacity="0.16" class="foreground-fill transparent-fill"/>"##,
            r##"<g fill="none" stroke="#2e3436" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" class="transparent-fill foreground-stroke">"##,
            $inner,
            r##"</g></svg>"##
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
            r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z" class="transparent-fill foreground-stroke"/><path d="M20 3v4" class="transparent-fill foreground-stroke"/><path d="M22 5h-4" class="transparent-fill foreground-stroke"/>"#
        ),
    ),
    (
        "boreal-sparkles-symbolic",
        jx_stroke_symbolic!(
            r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z" class="transparent-fill foreground-stroke"/>"#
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
        jx_emblem_symbolic!(
            r##"<path d="M7.5 16.5 3 22" class="transparent-fill foreground-stroke"/><path d="m3 22 3.5-3.5" class="transparent-fill foreground-stroke"/><path d="M12 8v2" class="transparent-fill foreground-stroke"/><path d="M11 9h2" class="transparent-fill foreground-stroke"/><circle cx="15.5" cy="9.5" r="0.6" fill="#2e3436" class="foreground-fill"/><circle cx="17.5" cy="12" r="0.6" fill="#2e3436" class="foreground-fill"/><path d="M5.5 13.5c-1 .8-1.6 2-1.4 3.4.2 1.6 1.6 2.6 3.1 2.3l1.1-.2c.6-.1 1.2-.5 1.5-1.1l.7-1.3c.3-.6.9-1 1.6-1h1.8c.7 0 1.3.4 1.6 1l.7 1.3c.3.6.9 1 1.5 1.1l1.1.2c1.5.3 2.9-.7 3.1-2.3.2-1.4-.4-2.6-1.4-3.4l-.9-.7c-.9-.7-2-1.1-3.1-1H8.5c-1.1 0-2.2.4-3.1 1z" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-development-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="m8 8-4 4 4 4" class="transparent-fill foreground-stroke"/><path d="m16 8 4 4-4 4" class="transparent-fill foreground-stroke"/><path d="m13.5 5-3 14" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-graphics-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M12 3.5 4 6.5v11l8 3 8-3v-11z" class="transparent-fill foreground-stroke"/><path d="M4 6.5 12 9.5l8-3" class="transparent-fill foreground-stroke"/><path d="M12 9.5v11" class="transparent-fill foreground-stroke"/><circle cx="12" cy="6.5" r="1" fill="#2e3436" class="foreground-fill"/><path d="m9 15 1.5-1.5 2 2 2-2.5 1.5 2" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-audio-video-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M9 18V6l10-2v11" class="transparent-fill foreground-stroke"/><circle cx="6.5" cy="18" r="2.8" class="transparent-fill foreground-stroke"/><circle cx="16.5" cy="15" r="2.8" class="transparent-fill foreground-stroke"/><circle cx="6.5" cy="18" r="0.9" fill="#2e3436" class="foreground-fill"/><circle cx="16.5" cy="15" r="0.9" fill="#2e3436" class="foreground-fill"/>"##
        ),
    ),
    (
        "boreal-cat-office-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M15 3H7a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V8z" class="transparent-fill foreground-stroke"/><path d="M15 3v5h5" class="transparent-fill foreground-stroke"/><path d="M9.5 12h6" class="transparent-fill foreground-stroke"/><path d="M9.5 15.5h6" class="transparent-fill foreground-stroke"/><path d="M9.5 8.8h2" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-network-symbolic",
        jx_emblem_symbolic!(
            r##"<circle cx="12" cy="12" r="8.5" class="transparent-fill foreground-stroke"/><path d="M3.5 12h17" class="transparent-fill foreground-stroke"/><path d="M12 3.5c2.4 2.3 3.6 5.2 3.6 8.5s-1.2 6.2-3.6 8.5c-2.4-2.3-3.6-5.2-3.6-8.5s1.2-6.2 3.6-8.5z" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-education-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="m12 4.5 9 4-9 4-9-4z" class="transparent-fill foreground-stroke"/><path d="M6 10.8V16c0 1.7 2.7 3 6 3s6-1.3 6-3v-5.2" class="transparent-fill foreground-stroke"/><path d="M20.5 9v5" class="transparent-fill foreground-stroke"/><circle cx="12" cy="8.5" r="0.9" fill="#2e3436" class="foreground-fill"/>"##
        ),
    ),
    (
        "boreal-cat-science-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M9.5 3h5" class="transparent-fill foreground-stroke"/><path d="M10.2 3v5.2L4.8 18a1.8 1.8 0 0 0 1.6 2.7h11.2a1.8 1.8 0 0 0 1.6-2.7L13.8 8.2V3" class="transparent-fill foreground-stroke"/><path d="M7.5 14.5h9" class="transparent-fill foreground-stroke"/><circle cx="10.2" cy="17" r="0.8" fill="#2e3436" class="foreground-fill"/><circle cx="13.5" cy="16.2" r="0.6" fill="#2e3436" class="foreground-fill"/>"##
        ),
    ),
    (
        "boreal-cat-system-symbolic",
        jx_emblem_symbolic!(
            r##"<rect x="4" y="4" width="16" height="16" rx="3" class="transparent-fill foreground-stroke"/><path d="M4 9.5h16" class="transparent-fill foreground-stroke"/><path d="M10 9.5V20" class="transparent-fill foreground-stroke"/><circle cx="7" cy="6.8" r="0.7" fill="#2e3436" class="foreground-fill"/><circle cx="9.3" cy="6.8" r="0.7" fill="#2e3436" class="foreground-fill"/><path d="m13 12.8 4 2.2-4 2.2z" fill="#2e3436" class="foreground-fill"/>"##
        ),
    ),
    (
        "boreal-cat-fonts-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M5 20c1.5-3.5 3-9.5 4-14 1 4.5 2.5 10.5 4 14" class="transparent-fill foreground-stroke"/><path d="M6.6 14.5h4.8" class="transparent-fill foreground-stroke"/><path d="M15 5.5c.8 2 2 3.6 3.5 4.5" class="transparent-fill foreground-stroke"/><path d="M18.5 10h2.5M17 13.5h4" class="transparent-fill foreground-stroke"/>"##
        ),
    ),
    (
        "boreal-cat-addons-symbolic",
        jx_emblem_symbolic!(
            r##"<path d="M12 4.8 5.2 8.4v7.2L12 19.2l6.8-3.6V8.4z" class="transparent-fill foreground-stroke"/><path d="M5.2 8.4 12 12l6.8-3.6" class="transparent-fill foreground-stroke"/><path d="M12 12v7.2" class="transparent-fill foreground-stroke"/><path d="M8.6 6.6 12 8.4l3.4-1.8" class="transparent-fill foreground-stroke"/><path d="M18.5 14.5h3M20 13v3" class="transparent-fill foreground-stroke"/>"##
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

const ICON_BUNDLE_SENTINEL: &str = "boreal-icons-v5.ready";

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

    for (name, svg) in CUSTOM_SYMBOLIC_ICONS {
        std::fs::write(actions_dir.join(format!("{name}.svg")), svg)?;
    }

    std::fs::write(sentinel, b"ok\n")?;
    Ok(())
}

/// Map legacy or curated YAML icon names onto Boreal's cohesive custom vector icon set.
pub fn normalize_curated_icon(raw: Option<&str>) -> &'static str {
    let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "boreal-sparkles-symbolic";
    };
    match name {
        "boreal-sparkles-symbolic" | "starred-symbolic" => "boreal-sparkles-symbolic",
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
    match kind {
        AppKind::CliCurated | AppKind::CliTool | AppKind::Console => {
            ("boreal-terminal-symbolic", "tile-tone-accent")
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
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
