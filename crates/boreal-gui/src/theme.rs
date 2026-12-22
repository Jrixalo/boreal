//! Jrixalo Design System v2.0.1 ("Frosted Espresso") dynamic theme engine for GTK4 / Libadwaita.
//!
//! Source of truth: `Jrixalo/jrixalo-design-system` (`ui/themes.json` -> `"jx"`, `ui/foundations.json`,
//! `tools/build.py` GTK4 target).
//!
//! Dynamically tracks `adw::StyleManager::default()` dark/light and high-contrast preferences so
//! every window, dialog, popover, banner, and boxed list adapts seamlessly while guaranteeing
//! WCAG 2.1 AA contrast (`>= 4.5:1` text, `>= 3.0:1` borders/outlines) in both themes.

use gtk4::gdk;
use libadwaita as adw;
use std::cell::RefCell;

/// Exact 14-token color palette from `jrixalo-design-system/ui/themes.json` (`"jx"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JxPalette {
    pub canvas: &'static str,
    pub surface: &'static str,
    pub raised: &'static str,
    pub soft: &'static str,
    pub ink: &'static str,
    pub muted: &'static str,
    pub accent: &'static str,
    pub on_accent: &'static str,
    pub border: &'static str,
    pub outline: &'static str,
    pub success: &'static str,
    pub danger: &'static str,
    pub warning: &'static str,
    pub info: &'static str,
}

/// Canonical `jx` Dark palette (`jrixalo-design-system` v2.0.1 — Coral & Cream on Warm Charcoal).
pub const JX_DARK: JxPalette = JxPalette {
    canvas: "#151517",
    surface: "#222225",
    raised: "#2D2D2F",
    soft: "#382A2A",
    ink: "#FFF3DF",
    muted: "#C6BDAF",
    accent: "#FF7055",
    on_accent: "#101014",
    border: "#6F6B66",
    outline: "#958F86",
    success: "#79DFAC",
    danger: "#FFA2AB",
    warning: "#F9C86B",
    info: "#9DCAFF",
};

/// Canonical `jx` Light palette (`jrixalo-design-system` v2.0.1 — Coral & Warm Paper).
pub const JX_LIGHT: JxPalette = JxPalette {
    canvas: "#FBF6F5",
    surface: "#FFFFFF",
    raised: "#F3F3F3",
    soft: "#F7EAE8",
    ink: "#151517",
    muted: "#525253",
    accent: "#AE321E",
    on_accent: "#FFFFFF",
    border: "#8F8F90",
    outline: "#858586",
    success: "#126642",
    danger: "#AD1C37",
    warning: "#815000",
    info: "#14559D",
};

/// Generate the GTK4 `@define-color` stylesheet for the active color scheme and contrast mode.
pub fn build_theme_css(dark: bool, high_contrast: bool) -> String {
    let p = if dark { JX_DARK } else { JX_LIGHT };

    // Subtle tonal companions derived strictly from the active JX palette.
    let (
        sidebar_bg,
        header_bg,
        header_sheen,
        glow_warm,
        glow_accent,
        hairline,
        card_hover_bg,
        console_bg,
        shadow_color,
    ) = if dark {
        (
            "#1B1B1E",
            "rgba(21, 21, 23, 0.90)",
            "rgba(255, 243, 223, 0.04)",
            "rgba(255, 243, 223, 0.075)",
            "rgba(255, 112, 85, 0.11)",
            if high_contrast {
                "rgba(149, 143, 134, 0.72)"
            } else {
                "rgba(111, 107, 102, 0.42)"
            },
            "rgba(255, 243, 223, 0.045)",
            "#121214",
            "rgba(0, 0, 0, 0.32)",
        )
    } else {
        (
            "#F5ECEA",
            "rgba(251, 246, 245, 0.92)",
            "rgba(255, 255, 255, 0.65)",
            "rgba(255, 255, 255, 0.70)",
            "rgba(174, 50, 30, 0.065)",
            if high_contrast {
                "rgba(133, 133, 134, 0.78)"
            } else {
                "rgba(143, 143, 144, 0.42)"
            },
            "rgba(21, 21, 23, 0.03)",
            "#F3ECEB",
            "rgba(21, 21, 23, 0.12)",
        )
    };

    let border_token = if high_contrast { p.outline } else { p.border };

    format!(
        "/* Generated dynamically by theme.rs from Jrixalo Design System v2.0.1 (jx) */
@define-color jx_canvas {canvas};
@define-color jx_surface {surface};
@define-color jx_raised {raised};
@define-color jx_soft {soft};
@define-color jx_ink {ink};
@define-color jx_muted {muted};
@define-color jx_accent {accent};
@define-color jx_on_accent {on_accent};
@define-color jx_border {border_token};
@define-color jx_outline {outline};
@define-color jx_success {success};
@define-color jx_danger {danger};
@define-color jx_warning {warning};
@define-color jx_info {info};

@define-color jx_sidebar_bg {sidebar_bg};
@define-color jx_header_bg {header_bg};
@define-color jx_header_sheen {header_sheen};
@define-color jx_glow_warm {glow_warm};
@define-color jx_glow_accent {glow_accent};
@define-color jx_hairline {hairline};
@define-color jx_card_hover_bg {card_hover_bg};
@define-color jx_console_bg {console_bg};
@define-color jx_shadow {shadow_color};

/* Libadwaita semantic overrides wired cleanly to JX v2.0.1 tokens */
@define-color window_bg_color @jx_canvas;
@define-color window_fg_color @jx_ink;
@define-color view_bg_color @jx_canvas;
@define-color view_fg_color @jx_ink;
@define-color headerbar_bg_color @jx_header_bg;
@define-color headerbar_fg_color @jx_ink;
@define-color headerbar_backdrop_color @jx_canvas;
@define-color headerbar_border_color @jx_hairline;
@define-color sidebar_bg_color @jx_sidebar_bg;
@define-color sidebar_fg_color @jx_ink;
@define-color sidebar_backdrop_color @jx_sidebar_bg;
@define-color sidebar_shade_color @jx_shadow;
@define-color secondary_sidebar_bg_color @jx_sidebar_bg;
@define-color secondary_sidebar_fg_color @jx_ink;
@define-color secondary_sidebar_backdrop_color @jx_sidebar_bg;
@define-color secondary_sidebar_shade_color @jx_shadow;
@define-color card_bg_color @jx_surface;
@define-color card_fg_color @jx_ink;
@define-color card_shade_color @jx_shadow;
@define-color thumbnail_bg_color @jx_surface;
@define-color thumbnail_fg_color @jx_ink;
@define-color popover_bg_color @jx_surface;
@define-color popover_fg_color @jx_ink;
@define-color dialog_bg_color @jx_surface;
@define-color dialog_fg_color @jx_ink;
@define-color accent_bg_color @jx_accent;
@define-color accent_fg_color @jx_on_accent;
@define-color accent_color @jx_accent;
@define-color success_bg_color @jx_success;
@define-color success_fg_color @jx_on_accent;
@define-color success_color @jx_success;
@define-color warning_bg_color @jx_warning;
@define-color warning_fg_color @jx_on_accent;
@define-color warning_color @jx_warning;
@define-color error_bg_color @jx_danger;
@define-color error_fg_color @jx_on_accent;
@define-color error_color @jx_danger;
@define-color destructive_bg_color @jx_danger;
@define-color destructive_fg_color @jx_on_accent;
@define-color destructive_color @jx_danger;
@define-color borders @jx_border;
@define-color shade_color @jx_shadow;
",
        canvas = p.canvas,
        surface = p.surface,
        raised = p.raised,
        soft = p.soft,
        ink = p.ink,
        muted = p.muted,
        accent = p.accent,
        on_accent = p.on_accent,
        outline = p.outline,
        success = p.success,
        danger = p.danger,
        warning = p.warning,
        info = p.info,
    )
}

/// Install the dynamic JX v2.0.1 token provider and the static application stylesheet onto the
/// active GDK display, automatically tracking live system Dark/Light and High-Contrast toggles.
pub fn install_jx_theme(display: &gdk::Display, app_css: &str) {
    let style_manager = adw::StyleManager::default();

    let token_provider = gtk4::CssProvider::new();
    token_provider.connect_parsing_error(|_, section, err| {
        tracing::warn!(
            start_line = section.start_location().lines(),
            error = %err,
            "JX theme token CSS parsing error"
        );
    });

    let apply_tokens = {
        let provider = token_provider.clone();
        move |sm: &adw::StyleManager| {
            let css = build_theme_css(sm.is_dark(), sm.is_high_contrast());
            provider.load_from_string(&css);
        }
    };

    apply_tokens(&style_manager);

    let app_provider = gtk4::CssProvider::new();
    app_provider.connect_parsing_error(|_, section, err| {
        tracing::warn!(
            start_line = section.start_location().lines(),
            error = %err,
            "Boreal style.css parsing error"
        );
    });
    app_provider.load_from_string(app_css);

    // Register above STYLE_PROVIDER_PRIORITY_USER (800) so desktop-generated ~/.config/gtk-4.0/gtk.css
    // overrides (e.g. COSMIC / tint scripts) never clobber Jrixalo Design System tokens.
    gtk4::style_context_add_provider_for_display(
        display,
        &token_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_USER + 1,
    );
    gtk4::style_context_add_provider_for_display(
        display,
        &app_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_USER + 2,
    );

    // Keep providers updated whenever the user switches GNOME/COSMIC/KDE dark or contrast settings.
    let tp_dark = token_provider.clone();
    style_manager.connect_dark_notify(move |sm| {
        let css = build_theme_css(sm.is_dark(), sm.is_high_contrast());
        tp_dark.load_from_string(&css);
    });

    let tp_hc = token_provider.clone();
    style_manager.connect_high_contrast_notify(move |sm| {
        let css = build_theme_css(sm.is_dark(), sm.is_high_contrast());
        tp_hc.load_from_string(&css);
    });

    // Retain providers for the lifetime of the GTK thread so signals stay connected cleanly.
    thread_local! {
        static INSTALLED_PROVIDERS: RefCell<Vec<gtk4::CssProvider>> = const { RefCell::new(Vec::new()) };
    }
    INSTALLED_PROVIDERS.with(|slot| {
        let mut guard = slot.borrow_mut();
        guard.clear();
        guard.push(token_provider);
        guard.push(app_provider);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_hex(hex: &str) -> (f64, f64, f64) {
        let h = hex.strip_prefix('#').expect("hex prefix");
        assert_eq!(h.len(), 6);
        let r = u8::from_str_radix(&h[0..2], 16).expect("r") as f64 / 255.0;
        let g = u8::from_str_radix(&h[2..4], 16).expect("g") as f64 / 255.0;
        let b = u8::from_str_radix(&h[4..6], 16).expect("b") as f64 / 255.0;
        (r, g, b)
    }

    fn linearize(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(hex: &str) -> f64 {
        let (r, g, b) = parse_hex(hex);
        0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
    }

    fn contrast_ratio(fg: &str, bg: &str) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn assert_palette_wcag(name: &str, p: JxPalette) {
        let text_surfaces = [
            ("canvas", p.canvas),
            ("surface", p.surface),
            ("raised", p.raised),
            ("soft", p.soft),
        ];

        for (sname, bg) in text_surfaces {
            let ink_cr = contrast_ratio(p.ink, bg);
            assert!(
                ink_cr >= 4.5,
                "{name}: ink ({}) on {sname} ({bg}) contrast {ink_cr:.2} < 4.5",
                p.ink
            );
            let muted_cr = contrast_ratio(p.muted, bg);
            assert!(
                muted_cr >= 4.5,
                "{name}: muted ({}) on {sname} ({bg}) contrast {muted_cr:.2} < 4.5",
                p.muted
            );
        }

        let on_accent_cr = contrast_ratio(p.on_accent, p.accent);
        assert!(
            on_accent_cr >= 4.5,
            "{name}: on_accent ({}) on accent ({}) contrast {on_accent_cr:.2} < 4.5",
            p.on_accent,
            p.accent
        );

        for (tname, fg) in [
            ("accent", p.accent),
            ("success", p.success),
            ("danger", p.danger),
            ("warning", p.warning),
            ("info", p.info),
        ] {
            for (sname, bg) in [("canvas", p.canvas), ("surface", p.surface)] {
                let cr = contrast_ratio(fg, bg);
                assert!(
                    cr >= 4.5,
                    "{name}: {tname} ({fg}) on {sname} ({bg}) contrast {cr:.2} < 4.5"
                );
            }
        }

        let border_surface = contrast_ratio(p.border, p.surface);
        assert!(
            border_surface >= 3.0,
            "{name}: border ({}) on surface ({}) contrast {border_surface:.2} < 3.0",
            p.border,
            p.surface
        );
        let outline_canvas = contrast_ratio(p.outline, p.canvas);
        assert!(
            outline_canvas >= 3.0,
            "{name}: outline ({}) on canvas ({}) contrast {outline_canvas:.2} < 3.0",
            p.outline,
            p.canvas
        );
    }

    #[test]
    fn jx_dark_and_light_palettes_clear_wcag_aa() {
        assert_palette_wcag("jx-dark", JX_DARK);
        assert_palette_wcag("jx-light", JX_LIGHT);
    }

    #[test]
    fn theme_css_defines_all_jx_and_libadwaita_tokens() {
        for (dark, hc) in [(true, false), (false, false), (true, true), (false, true)] {
            let css = build_theme_css(dark, hc);
            for token in [
                "@define-color jx_canvas",
                "@define-color jx_surface",
                "@define-color jx_raised",
                "@define-color jx_soft",
                "@define-color jx_ink",
                "@define-color jx_muted",
                "@define-color jx_accent",
                "@define-color jx_on_accent",
                "@define-color jx_border",
                "@define-color jx_outline",
                "@define-color jx_success",
                "@define-color jx_danger",
                "@define-color jx_warning",
                "@define-color jx_info",
                "@define-color accent_bg_color",
                "@define-color accent_fg_color",
                "@define-color card_bg_color",
            ] {
                assert!(
                    css.contains(token),
                    "missing {token} (dark={dark}, hc={hc})"
                );
            }
        }
    }
}
