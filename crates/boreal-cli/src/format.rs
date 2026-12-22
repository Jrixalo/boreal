// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal formatting utilities: ANSI palette, aligned tables, human sizes, badges,
//! launcher formatters (`rofi`/`fuzzel`/`wofi`), and `--json` / `--yaml` output helpers.

use boreal_core::{AppKind, ConfinementTier, SearchHit, TrustTier, WaylandFit, source_bits};
use serde::Serialize;

/// ANSI color styling controller honoring `--no-color` and `NO_COLOR`.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub color: bool,
}

impl Palette {
    pub fn new(no_color_flag: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        Self {
            color: !no_color_flag && !env_no_color,
        }
    }

    #[cfg(test)]
    pub fn plain() -> Self {
        Self { color: false }
    }

    fn wrap(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn bold(&self, s: &str) -> String {
        self.wrap("1", s)
    }

    pub fn dim(&self, s: &str) -> String {
        self.wrap("2", s)
    }

    pub fn cyan(&self, s: &str) -> String {
        self.wrap("36", s)
    }

    pub fn bold_cyan(&self, s: &str) -> String {
        self.wrap("1;36", s)
    }

    pub fn green(&self, s: &str) -> String {
        self.wrap("32", s)
    }

    pub fn bold_green(&self, s: &str) -> String {
        self.wrap("1;32", s)
    }

    pub fn yellow(&self, s: &str) -> String {
        self.wrap("33", s)
    }

    pub fn bold_yellow(&self, s: &str) -> String {
        self.wrap("1;33", s)
    }

    pub fn red(&self, s: &str) -> String {
        self.wrap("31", s)
    }

    pub fn bold_red(&self, s: &str) -> String {
        self.wrap("1;31", s)
    }
}

/// Format an unsigned byte count using binary IEC units (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format a signed byte delta with explicit `+` / `-` sign.
pub fn format_signed_bytes(bytes: i64) -> String {
    if bytes < 0 {
        format!("-{}", format_bytes(bytes.unsigned_abs()))
    } else if bytes > 0 {
        format!("+{}", format_bytes(bytes as u64))
    } else {
        "0 B".to_string()
    }
}

/// Format a UNIX epoch timestamp (seconds) as UTC ISO-like string via `jiff`.
pub fn format_timestamp(epoch_secs: i64) -> String {
    if epoch_secs <= 0 {
        return "-".to_string();
    }
    match jiff::Timestamp::from_second(epoch_secs) {
        Ok(ts) => {
            let s = ts.to_string();
            // Compact RFC3339 `YYYY-MM-DD HH:MM UTC`
            if s.len() >= 16 {
                format!("{} {} UTC", &s[..10], &s[11..16])
            } else {
                s
            }
        }
        Err(_) => epoch_secs.to_string(),
    }
}

/// Compact trust-tier badge styled with ANSI color.
pub fn trust_tier_badge(tier: TrustTier, palette: &Palette) -> String {
    match tier {
        TrustTier::Tier1OfficialOrVerifiedFoss => palette.bold_green("T1·Verified"),
        TrustTier::Tier2VerifiedUpstreamBinary => palette.cyan("T2·Upstream"),
        TrustTier::Tier3CommunityPackaged => palette.yellow("T3·Community"),
        TrustTier::Tier4UnreviewedThirdParty => palette.bold_yellow("T4·3rdParty"),
        TrustTier::Tier5UnverifiedLocal => palette.bold_red("T5·Local"),
    }
}

/// Plain compact trust label (for TUI or JSON-adjacent views).
pub fn trust_tier_short(tier: TrustTier) -> &'static str {
    match tier {
        TrustTier::Tier1OfficialOrVerifiedFoss => "T1 Official/Verified FOSS",
        TrustTier::Tier2VerifiedUpstreamBinary => "T2 Verified Upstream",
        TrustTier::Tier3CommunityPackaged => "T3 Community",
        TrustTier::Tier4UnreviewedThirdParty => "T4 3rd-Party",
        TrustTier::Tier5UnverifiedLocal => "T5 Unverified Local",
    }
}

/// Styled confinement badge honoring the Anti-Paradox Law.
pub fn confinement_badge(tier: ConfinementTier, palette: &Palette) -> String {
    match tier {
        ConfinementTier::StrictSandbox => palette.bold_green("Strict Sandbox"),
        ConfinementTier::ScopedSandboxTight => palette.green("Scoped Sandbox"),
        ConfinementTier::ScopedSandboxBroad => palette.yellow("Broad Sandbox"),
        ConfinementTier::EscapeCapableSandbox => palette.bold_yellow("Sandbox Escape"),
        ConfinementTier::UnsandboxedHost => palette.red("Unsandboxed Host"),
        ConfinementTier::Unknown => palette.dim("Unknown (No Metadata)"),
    }
}

/// Styled Wayland hardware fit badge.
pub fn wayland_badge(fit: WaylandFit, palette: &Palette) -> String {
    match fit {
        WaylandFit::WaylandNative => palette.green("Wayland Native"),
        WaylandFit::WaylandReadyNeedsToggle => palette.yellow("Wayland Ready (Toggle)"),
        WaylandFit::XWaylandLegacy => palette.bold_yellow("XWayland Legacy"),
        WaylandFit::TerminalOrHeadless => palette.cyan("CLI / Terminal"),
        WaylandFit::Unknown => palette.dim("Display Unknown"),
    }
}

/// Human-friendly kind tag.
pub fn app_kind_short(kind: AppKind) -> &'static str {
    match kind {
        AppKind::Desktop => "App",
        AppKind::Console => "Console",
        AppKind::CliCurated => "CLI",
        AppKind::CliTool => "CLI",
        AppKind::Addon => "Addon",
        AppKind::Font => "Font",
        AppKind::Inputmethod => "IME",
        AppKind::ShellExtension => "Ext",
        AppKind::Runtime => "Runtime",
        AppKind::Library => "Lib",
        AppKind::MetaGroup => "Group",
    }
}

/// Decode `source_mask` bitfield into short human origin tags.
pub fn source_mask_tags(mask: i64) -> Vec<&'static str> {
    let mut out = Vec::new();
    if (mask & source_bits::FLATPAK_FLATHUB) != 0 {
        out.push("flathub");
    }
    if (mask & source_bits::FLATPAK_FEDORA_OCI) != 0 {
        out.push("fedora-oci");
    }
    if (mask & source_bits::FLATPAK_OTHER) != 0 {
        out.push("flatpak");
    }
    if (mask & source_bits::RPM_FEDORA) != 0 {
        out.push("fedora-rpm");
    }
    if (mask & source_bits::RPM_THIRDPARTY) != 0 {
        out.push("3p-rpm");
    }
    if (mask & source_bits::HOMEBREW) != 0 {
        out.push("brew");
    }
    if (mask & source_bits::DISTROBOX) != 0 {
        out.push("distrobox");
    }
    if (mask & source_bits::APPIMAGE) != 0 {
        out.push("appimage");
    }
    out
}

/// Truncate a string cleanly at character boundaries, appending `…` if truncated.
pub fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Compute visible terminal column width of a string excluding ANSI CSI escapes.
pub fn visible_width(s: &str) -> usize {
    let mut width = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for esc in chars.by_ref() {
                if ('@'..='~').contains(&esc) {
                    break;
                }
            }
        } else {
            width += 1;
        }
    }
    width
}

/// Render an aligned multi-column table that accurately pads ANSI-colored cells.
pub fn render_table(headers: &[&str], rows: &[Vec<String>], palette: &Palette) -> String {
    let cols = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| visible_width(h)).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            widths[i] = widths[i].max(visible_width(cell));
        }
    }

    let mut out = String::new();

    // Header line
    for (i, header) in headers.iter().enumerate() {
        let pad = widths[i].saturating_sub(visible_width(header));
        let styled = palette.bold(header);
        out.push_str(&styled);
        if i + 1 < cols {
            out.push_str(&" ".repeat(pad + 2));
        }
    }
    out.push('\n');

    // Divider line
    let divider_cells: Vec<String> = widths.iter().map(|&w| "─".repeat(w)).collect();
    out.push_str(&palette.dim(&divider_cells.join("  ")));
    out.push('\n');

    // Data rows
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            out.push_str(cell);
            if i + 1 < cols {
                let pad = widths[i].saturating_sub(visible_width(cell));
                out.push_str(&" ".repeat(pad + 2));
            }
        }
        out.push('\n');
    }

    out
}

/// Format search hits as a rich aligned terminal table.
pub fn format_search_table(hits: &[SearchHit], palette: &Palette) -> String {
    if hits.is_empty() {
        return format!("{}\n", palette.dim("No matching applications found."));
    }
    let headers = [
        "NAME", "ID", "KIND", "TRUST", "SOURCES", "STATUS", "SUMMARY",
    ];
    let mut rows = Vec::with_capacity(hits.len());
    for h in hits {
        let name = if let Some(bin) = &h.matched_binary {
            format!("{} ({})", h.display_name, palette.cyan(bin))
        } else {
            h.display_name.clone()
        };
        let sources = source_mask_tags(h.source_mask).join(",");
        let status = if h.has_security_update {
            palette.bold_red("SEC-UPD")
        } else if h.has_update {
            palette.bold_yellow("UPDATE")
        } else if h.installed_mask != 0 {
            palette.green("installed")
        } else {
            palette.dim("-")
        };
        rows.push(vec![
            name,
            truncate_ellipsis(&h.canonical_id, 32),
            app_kind_short(h.app_kind).to_string(),
            trust_tier_badge(h.trust_tier, palette),
            if sources.is_empty() {
                "-".to_string()
            } else {
                sources
            },
            status,
            truncate_ellipsis(&h.summary, 48),
        ]);
    }
    render_table(&headers, &rows, palette)
}

/// Format search hits for `rofi -dmenu` (using rofi `\0icon\x1f` protocol when icon exists).
pub fn format_search_rofi(hits: &[SearchHit]) -> String {
    let mut out = String::new();
    for h in hits {
        let installed_mark = if h.installed_mask != 0 {
            " [installed]"
        } else {
            ""
        };
        let label = format!(
            "{}{} — {} ({})",
            h.display_name,
            installed_mark,
            truncate_ellipsis(&h.summary, 64),
            h.canonical_id
        );
        if let Some(icon) = &h.icon_local_path {
            out.push_str(&format!("{label}\0icon\x1f{icon}\n"));
        } else {
            out.push_str(&format!("{label}\n"));
        }
    }
    out
}

/// Format search hits for `fuzzel --dmenu` (supports `\0icon\x1f` protocol).
pub fn format_search_fuzzel(hits: &[SearchHit]) -> String {
    let mut out = String::new();
    for h in hits {
        let bin_tag = h
            .matched_binary
            .as_deref()
            .map(|b| format!(" [{b}]"))
            .unwrap_or_default();
        let label = format!(
            "{}{} · {} [{}]",
            h.display_name,
            bin_tag,
            truncate_ellipsis(&h.summary, 60),
            h.canonical_id
        );
        if let Some(icon) = &h.icon_local_path {
            out.push_str(&format!("{label}\0icon\x1f{icon}\n"));
        } else {
            out.push_str(&format!("{label}\n"));
        }
    }
    out
}

/// Format search hits for `wofi --dmenu` (`img:<path>:text:<label>` when local icon exists).
pub fn format_search_wofi(hits: &[SearchHit]) -> String {
    let mut out = String::new();
    for h in hits {
        let label = format!(
            "{} — {} ({})",
            h.display_name,
            truncate_ellipsis(&h.summary, 60),
            h.canonical_id
        );
        if let Some(icon) = &h.icon_local_path {
            out.push_str(&format!("img:{icon}:text:{label}\n"));
        } else {
            out.push_str(&format!("{label}\n"));
        }
    }
    out
}

/// Serialize a value to pretty JSON or YAML string when `--json` or `--yaml` is enabled.
pub fn serialize_structured<T: Serialize>(
    value: &T,
    json: bool,
    yaml: bool,
) -> anyhow::Result<Option<String>> {
    if json {
        Ok(Some(serde_json::to_string_pretty(value)?))
    } else if yaml {
        let y = serde_saphyr::to_string(value)
            .map_err(|e| anyhow::anyhow!("YAML serialization failed: {e}"))?;
        Ok(Some(y))
    } else {
        Ok(None)
    }
}

/// Emit a structured value directly to stdout if `--json` or `--yaml` was requested.
/// Returns `Ok(true)` if output was emitted, `Ok(false)` if caller should print human text.
pub fn emit_if_structured<T: Serialize>(value: &T, json: bool, yaml: bool) -> anyhow::Result<bool> {
    if let Some(rendered) = serialize_structured(value, json, yaml)? {
        println!("{rendered}");
        Ok(true)
    } else {
        Ok(false)
    }
}
