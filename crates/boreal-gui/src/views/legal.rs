// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Legal & Privacy centre, offline Third-Party Licence Explorer, Data Management
//! live controls, sanitised diagnostic export, and first-launch welcome screen.
//!
//! Everything here is native GTK4 / Libadwaita (zero WebKit, zero Electron, zero
//! remote pages) and works fully offline from documents and licence data embedded
//! in the Boreal binary.

use crate::state::{AppContext, UiColorScheme, UiSettings, format_bytes};
use crate::views::widgets::{
    build_pill, confirm_open_external_url, contextual_notice_alert, jx_alert, jx_section_overline,
    plain_action_row, plain_alert_dialog, plain_pref_group, plain_toast,
};
use boreal_core::data_management::{
    LocalDataUsage, clear_download_cache, clear_media_cache, clear_terminal_history,
    data_locations, inspect_local_data,
};
use boreal_core::legal::{
    DOC_DISCLAIMER, DOC_LICENSE, DOC_PRIVACY, DOC_SECURITY, DOC_TERMS, DOC_TRADEMARKS,
    LEGAL_DOCUMENT_VERSION, LEGAL_LAST_UPDATED, LegalDocument, document_text, overview_markdown,
};
use boreal_core::notices::ContextualNoticeKind;
use boreal_core::privacy::sanitize_diagnostics;
use boreal_core::third_party::{
    filter_packages, license_texts_for, third_party_license_data, unique_license_expressions,
};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const REPO_BASE_URL: &str = "https://github.com/Jrixalo/boreal";

fn source_document_url(path: &str) -> String {
    format!("{REPO_BASE_URL}/blob/main/{path}")
}

/// Shorten long SPDX expressions for compact selector labels while preserving the exact
/// expression for filtering and display in the detail panel.
fn shorten_label(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = chars[..keep].iter().collect();
    out.push('…');
    out
}

// ==================== Legal Section Navigation ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegalSection {
    Overview,
    Privacy,
    Terms,
    License,
    ThirdParty,
    Disclaimer,
    Trademarks,
    Security,
    Data,
    Diagnostics,
}

impl LegalSection {
    pub const ALL: [Self; 10] = [
        Self::Overview,
        Self::Privacy,
        Self::Terms,
        Self::License,
        Self::ThirdParty,
        Self::Disclaimer,
        Self::Trademarks,
        Self::Security,
        Self::Data,
        Self::Diagnostics,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Privacy => "privacy",
            Self::Terms => "terms",
            Self::License => "license",
            Self::ThirdParty => "third_party",
            Self::Disclaimer => "disclaimer",
            Self::Trademarks => "trademarks",
            Self::Security => "security",
            Self::Data => "data",
            Self::Diagnostics => "diagnostics",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Privacy => "Privacy Policy",
            Self::Terms => "Terms of Use",
            Self::License => "Software Licence",
            Self::ThirdParty => "Third-Party Licences",
            Self::Disclaimer => "Warranty & Disclaimers",
            Self::Trademarks => "Copyright & Trademarks",
            Self::Security => "Security & Reporting",
            Self::Data => "Data Management",
            Self::Diagnostics => "Diagnostics & Export",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Overview => "boreal-info-symbolic",
            Self::Privacy => "boreal-sandbox-symbolic",
            Self::Terms => "boreal-doc-symbolic",
            Self::License => "boreal-verified-symbolic",
            Self::ThirdParty => "boreal-package-symbolic",
            Self::Disclaimer => "boreal-warning-symbolic",
            Self::Trademarks => "boreal-logo-symbolic",
            Self::Security => "boreal-key-symbolic",
            Self::Data => "boreal-storage-symbolic",
            Self::Diagnostics => "boreal-doctor-symbolic",
        }
    }
}

/// Map CLI-style aliases, doc IDs and page names onto a canonical section.
pub fn canonical_legal_section(raw: &str) -> Option<LegalSection> {
    let key = raw.trim().to_ascii_lowercase();
    let key = match key.as_str() {
        "" | "overview" | "legal" | "legal-and-privacy" => "overview",
        "privacy" | "privacy-policy" => "privacy",
        "terms" | "terms-of-use" => "terms",
        "license" | "licence" | "software-licence" | "software-license" => "license",
        "third_party"
        | "third-party"
        | "third-party-licences"
        | "third-party-licenses"
        | "third_party_licences"
        | "licenses"
        | "licences"
        | "notices" => "third_party",
        "disclaimer" | "warranty" | "warranties" | "warranty-and-disclaimers" => "disclaimer",
        "trademarks"
        | "trademark"
        | "copyright"
        | "copyright-and-trademarks"
        | "copyright-trademarks" => "trademarks",
        "security" | "security-and-reporting" | "security-reporting" => "security",
        "data" | "data-management" | "data_management" | "storage" => "data",
        "diagnostics" | "diagnostic" | "diagnostics-export" | "export" => "diagnostics",
        _ => return None,
    };
    LegalSection::ALL.iter().copied().find(|s| s.id() == key)
}

type SectionHandler = Rc<dyn Fn(LegalSection)>;

/// Shared navigation and toast handle for the Legal & Privacy centre pages.
struct LegalNav {
    toast_overlay: adw::ToastOverlay,
    show_section: RefCell<Option<SectionHandler>>,
}

impl LegalNav {
    fn new(toast_overlay: adw::ToastOverlay) -> Rc<Self> {
        Rc::new(Self {
            toast_overlay,
            show_section: RefCell::new(None),
        })
    }

    fn toast(&self, message: &str) {
        self.toast_overlay.add_toast(plain_toast(message));
    }

    fn show_section(&self, section: LegalSection) {
        let cb = self.show_section.borrow().clone();
        if let Some(cb) = cb {
            cb(section);
        }
    }
}

/// Collects `adw::PreferencesGroup` sections and wraps them in a readable, scrollable
/// native page (bounded reading width, responsive narrow widths).
struct PageBuilder {
    title: String,
    summary: Option<String>,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl PageBuilder {
    fn new(title: &str, summary: Option<&str>) -> Self {
        Self {
            title: title.to_string(),
            summary: summary.map(str::to_string),
            groups: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, group: &adw::PreferencesGroup) {
        self.groups.borrow_mut().push(group.clone());
    }

    fn finish(&self) -> gtk4::Widget {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(16)
            .margin_top(20)
            .margin_bottom(28)
            .margin_start(22)
            .margin_end(22)
            .hexpand(true)
            .build();
        root.append(
            &gtk4::Label::builder()
                .label(&self.title)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(80)
                .css_classes(["title-1"])
                .build(),
        );
        if let Some(summary) = self.summary.as_deref() {
            let lbl = gtk4::Label::builder()
                .label(summary)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .max_width_chars(90)
                .css_classes(["jx-editorial"])
                .build();
            root.append(&lbl);
        }
        let groups: Vec<adw::PreferencesGroup> = self.groups.borrow().clone();
        for group in groups {
            root.append(&group);
        }
        let clamp = adw::Clamp::builder().maximum_size(820).child(&root).build();
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&clamp)
            .build();
        scroll.upcast::<gtk4::Widget>()
    }
}

// ==================== Native Markdown Renderer ====================

/// One block of a small, safe Markdown subset used by bundled legal documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String },
    Bullet { text: String },
    Quote { text: String },
    Code { text: String },
    Rule,
}

/// Parse bundled legal Markdown into heading, paragraph, list, quote, code and rule blocks.
pub fn parse_markdown_blocks(markdown: &str) -> Vec<MdBlock> {
    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut paragraph = String::new();
    let mut hard_break_next = false;
    let mut code_lines: Vec<String> = Vec::new();
    let mut in_code = false;

    let flush_paragraph = |paragraph: &mut String, blocks: &mut Vec<MdBlock>| {
        let trimmed = paragraph.trim();
        if !trimmed.is_empty() {
            blocks.push(MdBlock::Paragraph {
                text: trimmed.to_string(),
            });
        }
        paragraph.clear();
    };

    for raw_line in markdown.lines() {
        let line_no_cr = raw_line.trim_end_matches('\r');
        if line_no_cr.trim_start().starts_with("```") {
            if in_code {
                blocks.push(MdBlock::Code {
                    text: code_lines.join("\n"),
                });
                code_lines.clear();
                in_code = false;
            } else {
                flush_paragraph(&mut paragraph, &mut blocks);
                hard_break_next = false;
                in_code = true;
            }
            continue;
        }
        if in_code {
            code_lines.push(line_no_cr.to_string());
            continue;
        }

        let trimmed = line_no_cr.trim();
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            hard_break_next = false;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("---")
            && rest.trim_matches('-').is_empty()
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            hard_break_next = false;
            blocks.push(MdBlock::Rule);
            continue;
        }

        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if hashes > 0 && hashes <= 6 {
            let rest = &trimmed[hashes..];
            if rest.starts_with(' ') {
                flush_paragraph(&mut paragraph, &mut blocks);
                hard_break_next = false;
                blocks.push(MdBlock::Heading {
                    level: hashes as u8,
                    text: rest.trim().to_string(),
                });
                continue;
            }
        }

        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            hard_break_next = false;
            blocks.push(MdBlock::Bullet {
                text: rest.trim().to_string(),
            });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("> ") {
            flush_paragraph(&mut paragraph, &mut blocks);
            hard_break_next = false;
            blocks.push(MdBlock::Quote {
                text: rest.trim().to_string(),
            });
            continue;
        }

        let hard_break = line_no_cr.ends_with("  ");
        if !paragraph.is_empty() {
            if hard_break_next {
                paragraph.push('\n');
            } else {
                paragraph.push(' ');
            }
        }
        paragraph.push_str(trimmed);
        hard_break_next = hard_break;
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    if in_code && !code_lines.is_empty() {
        blocks.push(MdBlock::Code {
            text: code_lines.join("\n"),
        });
    }
    blocks
}

fn escape_markup(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

fn escape_href(url: &str) -> String {
    url.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Convert inline Markdown (bold, inline code, http(s)/mailto links) into safe Pango markup.
pub fn inline_markdown_to_pango(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let bold = rest.find("**");
        let code = rest.find('`');
        let link = rest.find('[');
        let Some(pos) = [bold, code, link].into_iter().flatten().min() else {
            out.push_str(&escape_markup(rest));
            break;
        };
        if pos > 0 {
            out.push_str(&escape_markup(&rest[..pos]));
            rest = &rest[pos..];
        }
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                out.push_str("<b>");
                out.push_str(&escape_markup(&after[..end]));
                out.push_str("</b>");
                rest = &after[end + 2..];
            } else {
                out.push_str("**");
                rest = after;
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.push_str("<tt>");
                out.push_str(&escape_markup(&after[..end]));
                out.push_str("</tt>");
                rest = &after[end + 1..];
            } else {
                out.push('`');
                rest = after;
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(close_label) = after.find("](") {
                let after_paren = &after[close_label + 2..];
                if let Some(close_url) = after_paren.find(')') {
                    let label = &after[..close_label];
                    let url = &after_paren[..close_url];
                    let valid = url.starts_with("https://")
                        || url.starts_with("http://")
                        || url.starts_with("mailto:");
                    if valid {
                        out.push_str("<a href=\"");
                        out.push_str(&escape_href(url));
                        out.push_str("\">");
                        out.push_str(&escape_markup(label));
                        out.push_str("</a>");
                    } else {
                        out.push_str(&escape_markup(label));
                    }
                    rest = &after_paren[close_url + 1..];
                    continue;
                }
            }
            out.push('[');
            rest = after;
            continue;
        }
        // Unreachable in practice, but never loop forever.
        let ch = rest.chars().next().unwrap_or(' ');
        out.push_str(&escape_markup(&ch.to_string()));
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn block_search_text(block: &MdBlock) -> String {
    match block {
        MdBlock::Heading { text, .. }
        | MdBlock::Paragraph { text }
        | MdBlock::Bullet { text }
        | MdBlock::Quote { text } => text.clone(),
        MdBlock::Code { text } => text.clone(),
        MdBlock::Rule => String::new(),
    }
}

fn markup_label(markup: &str, css: &[&str]) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(90)
        .selectable(true)
        .css_classes(css.to_vec())
        .build();
    label.set_use_markup(true);
    label.set_markup(markup);
    label
}

fn connect_markup_links(label: &gtk4::Label, ctx: &Rc<AppContext>) {
    let ctx_c = Rc::clone(ctx);
    label.connect_activate_link(move |_, uri| {
        confirm_open_external_url(&ctx_c, uri);
        glib::Propagation::Stop
    });
}

fn clear_container(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn render_markdown_blocks(
    container: &gtk4::Box,
    blocks: &[MdBlock],
    ctx: &Rc<AppContext>,
    query: &str,
) -> (usize, usize) {
    clear_container(container);
    let needle = query.trim().to_ascii_lowercase();
    let total = blocks
        .iter()
        .filter(|b| !matches!(b, MdBlock::Rule))
        .count();
    let mut shown = 0usize;

    for block in blocks {
        if matches!(block, MdBlock::Rule) {
            if needle.is_empty() {
                let sep = gtk4::Separator::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .margin_top(6)
                    .margin_bottom(6)
                    .build();
                container.append(&sep);
            }
            continue;
        }
        if !needle.is_empty()
            && !block_search_text(block)
                .to_ascii_lowercase()
                .contains(&needle)
        {
            continue;
        }
        shown += 1;
        match block {
            MdBlock::Heading { level, text } => {
                let css = match level {
                    1 => "title-1",
                    2 => "title-2",
                    3 => "title-3",
                    _ => "heading",
                };
                let markup = inline_markdown_to_pango(text);
                let label = markup_label(&markup, &[css]);
                if *level >= 2 {
                    label.set_margin_top(8);
                }
                connect_markup_links(&label, ctx);
                container.append(&label);
            }
            MdBlock::Paragraph { text } => {
                let markup = inline_markdown_to_pango(text);
                let label = markup_label(&markup, &["jx-legal-body"]);
                connect_markup_links(&label, ctx);
                container.append(&label);
            }
            MdBlock::Bullet { text } => {
                let markup = format!("• {}", inline_markdown_to_pango(text));
                let label = markup_label(&markup, &["jx-legal-body"]);
                label.set_margin_start(14);
                connect_markup_links(&label, ctx);
                container.append(&label);
            }
            MdBlock::Quote { text } => {
                let markup = inline_markdown_to_pango(text);
                let label = markup_label(&markup, &["jx-editorial", "jx-legal-quote"]);
                label.set_margin_start(12);
                connect_markup_links(&label, ctx);
                container.append(&label);
            }
            MdBlock::Code { text } => {
                let label = markup_label(&escape_markup(text), &["jx-mono", "jx-legal-code"]);
                container.append(&label);
            }
            MdBlock::Rule => {}
        }
    }

    if shown == 0 && !needle.is_empty() {
        container.append(
            &gtk4::Label::builder()
                .label("No matching text in this document.")
                .xalign(0.0)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }
    (shown, total)
}

fn render_plaintext_document(container: &gtk4::Box, text: &str, query: &str) -> (usize, usize) {
    clear_container(container);
    let needle = query.trim().to_ascii_lowercase();
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let shown_text = if needle.is_empty() {
        text.to_string()
    } else {
        let matched: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|l| l.to_ascii_lowercase().contains(&needle))
            .collect();
        matched.join("\n")
    };
    let shown = if needle.is_empty() {
        total
    } else {
        shown_text.lines().count()
    };
    let label = gtk4::Label::builder()
        .label(&shown_text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(100)
        .selectable(true)
        .css_classes(["jx-mono", "jx-legal-code"])
        .build();
    container.append(&label);
    if shown == 0 && !needle.is_empty() {
        container.append(
            &gtk4::Label::builder()
                .label("No matching lines in this document.")
                .xalign(0.0)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }
    (shown, total)
}

fn search_results_label(query: &str, shown: usize, total: usize, plaintext: bool) -> String {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        if plaintext {
            format!("Full authoritative English text · {total} lines · search shows matching lines")
        } else {
            format!("Full document · {total} sections")
        }
    } else if shown == 0 {
        format!("No matches for “{trimmed}”")
    } else if plaintext {
        format!("{shown} matching line(s) of {total}")
    } else {
        format!("{shown} matching section(s) of {total}")
    }
}

// ==================== Document Pages ====================

fn build_document_page(
    ctx: &Rc<AppContext>,
    nav: &Rc<LegalNav>,
    doc: &'static LegalDocument,
) -> gtk4::Widget {
    let page = PageBuilder::new(doc.title, Some(doc.summary));
    let group = plain_pref_group("", None);
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(16)
        .margin_end(16)
        .build();

    let meta_text = format!(
        "Document version {} · Last updated {} · Source: {}",
        doc.version, doc.last_updated, doc.source_path
    );
    content.append(
        &gtk4::Label::builder()
            .label(&meta_text)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(90)
            .css_classes(["caption", "dim-label"])
            .build(),
    );

    if doc.id == "license" {
        content.append(
            &gtk4::Label::builder()
                .label("This is the authoritative English text of the GNU General Public License v3.0 or later. Localised summaries do not replace or control this licence text.")
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .max_width_chars(90)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }

    let actions_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let copy_btn = gtk4::Button::builder()
        .label("Copy Full Text")
        .tooltip_text(format!("Copy the full {} text to the clipboard", doc.title))
        .css_classes(["jx-btn-secondary"])
        .build();
    copy_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Copy full text of {}",
        doc.title
    ))]);
    let source_btn = gtk4::Button::builder()
        .label("Open Source Document")
        .tooltip_text(format!(
            "Open {} in your browser on github.com",
            doc.source_path
        ))
        .css_classes(["jx-btn-secondary"])
        .build();
    source_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Open source document {} in browser",
        doc.source_path
    ))]);
    actions_row.append(&copy_btn);
    actions_row.append(&source_btn);
    content.append(&actions_row);

    let status_label = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(90)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&status_label);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(format!("Search within {}…", doc.title))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(&format!(
        "Search within {}",
        doc.title
    ))]);
    content.append(&search_entry);

    let results_label = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(90)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&results_label);

    let body_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    content.append(&body_box);

    let full_text = document_text(doc);
    let plaintext = doc.id == "license";

    {
        let nav_w = Rc::downgrade(nav);
        let full_copy = full_text.clone();
        copy_btn.connect_clicked(move |btn| {
            btn.clipboard().set_text(&full_copy);
            if let Some(n) = nav_w.upgrade() {
                n.toast(&format!("Copied {} to clipboard", doc.title));
            }
        });
    }
    {
        let ctx_c = Rc::clone(ctx);
        let url = source_document_url(doc.source_path);
        let status_w = status_label.downgrade();
        source_btn.connect_clicked(move |_| {
            if let Some(l) = status_w.upgrade() {
                l.set_label(&format!("Opening external destination: {url}"));
            }
            confirm_open_external_url(&ctx_c, &url);
        });
    }
    {
        let ctx_c = Rc::clone(ctx);
        let body_w = body_box.downgrade();
        let results_w = results_label.downgrade();
        let text_rc = Rc::new(full_text.clone());
        search_entry.connect_search_changed(move |entry| {
            let (Some(body), Some(results)) = (body_w.upgrade(), results_w.upgrade()) else {
                return;
            };
            let query = entry.text();
            let (shown, total) = if plaintext {
                render_plaintext_document(&body, &text_rc, &query)
            } else {
                let blocks = parse_markdown_blocks(&text_rc);
                render_markdown_blocks(&body, &blocks, &ctx_c, &query)
            };
            results.set_label(&search_results_label(&query, shown, total, plaintext));
        });
    }

    // Initial render of the full document.
    {
        let (shown, total) = if plaintext {
            render_plaintext_document(&body_box, &full_text, "")
        } else {
            let blocks = parse_markdown_blocks(&full_text);
            render_markdown_blocks(&body_box, &blocks, ctx, "")
        };
        results_label.set_label(&search_results_label("", shown, total, plaintext));
    }

    group.add(&content);
    page.add(&group);
    page.finish()
}

// ==================== Overview Page ====================

fn build_overview_page(ctx: &Rc<AppContext>, nav: &Rc<LegalNav>) -> gtk4::Widget {
    let page = PageBuilder::new("Legal & Privacy", None);

    let overview_desc = format!(
        "Overview of Boreal's legal documents, privacy approach and data controls. Document version {LEGAL_DOCUMENT_VERSION} · Last updated {LEGAL_LAST_UPDATED}."
    );
    let group = plain_pref_group("", Some(&overview_desc));
    let intro = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(16)
        .margin_end(16)
        .build();
    let mut blocks = parse_markdown_blocks(&overview_markdown());
    // The page already shows the "Legal & Privacy" heading; drop the document's duplicate H1.
    if matches!(blocks.first(), Some(MdBlock::Heading { level: 1, .. })) {
        blocks.remove(0);
    }
    let body_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    render_markdown_blocks(&body_box, &blocks, ctx, "");
    intro.append(&body_box);
    group.add(&intro);
    page.add(&group);

    let nav_group = plain_pref_group(
        "Documents & Centres",
        Some("Open any section directly. All documents are bundled offline with Boreal."),
    );
    for section in LegalSection::ALL {
        if section == LegalSection::Overview {
            continue;
        }
        let row = plain_action_row(section.title(), Some(section_description(section)));
        row.add_prefix(&gtk4::Image::from_icon_name(section.icon()));
        row.set_activatable(true);
        row.add_suffix(&gtk4::Image::from_icon_name(
            "boreal-chevron-right-symbolic",
        ));
        let nav_w = Rc::downgrade(nav);
        row.connect_activated(move |_| {
            if let Some(n) = nav_w.upgrade() {
                n.show_section(section);
            }
        });
        nav_group.add(&row);
    }
    page.add(&nav_group);

    let related_group = plain_pref_group("Related Sources & Reporting", None);
    let audit_row = plain_action_row(
        "Data-Flow Audit (docs/DATA-FLOW-AUDIT.md)",
        Some(
            "Source-level audit of network flows, local storage and retention behind the Privacy Policy",
        ),
    );
    audit_row.add_prefix(&gtk4::Image::from_icon_name("boreal-doc-symbolic"));
    let audit_btn = gtk4::Button::builder()
        .label("Open")
        .valign(gtk4::Align::Center)
        .tooltip_text("Open data-flow audit source document on github.com")
        .build();
    audit_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open data-flow audit source document in browser",
    )]);
    {
        let ctx_c = Rc::clone(ctx);
        audit_btn.connect_clicked(move |_| {
            confirm_open_external_url(&ctx_c, &source_document_url("docs/DATA-FLOW-AUDIT.md"));
        });
    }
    audit_row.add_suffix(&audit_btn);
    related_group.add(&audit_row);

    let security_row = plain_action_row(
        "Report a Security Vulnerability",
        Some("Private GitHub Security Advisories: https://github.com/Jrixalo/boreal/security"),
    );
    security_row.add_prefix(&gtk4::Image::from_icon_name("boreal-key-symbolic"));
    let security_btn = gtk4::Button::builder()
        .label("Open")
        .valign(gtk4::Align::Center)
        .tooltip_text("Open the repository Security page on github.com")
        .build();
    security_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open Boreal security reporting page in browser",
    )]);
    {
        let ctx_c = Rc::clone(ctx);
        security_btn.connect_clicked(move |_| {
            confirm_open_external_url(&ctx_c, "https://github.com/Jrixalo/boreal/security");
        });
    }
    security_row.add_suffix(&security_btn);
    related_group.add(&security_row);
    page.add(&related_group);

    page.finish()
}

fn section_description(section: LegalSection) -> &'static str {
    match section {
        LegalSection::Overview => "Overview of Boreal's legal and privacy information",
        LegalSection::Privacy => {
            "What Boreal processes locally, external connections, retention and data deletion"
        }
        LegalSection::Terms => "Informational notices; does not restrict GPL-3.0-or-later rights",
        LegalSection::License => {
            "GNU General Public License v3.0 or later (official unmodified English text)"
        }
        LegalSection::ThirdParty => {
            "Offline searchable explorer of dependency licences and attribution"
        }
        LegalSection::Disclaimer => {
            "GPL warranty terms, operation risks and preserved statutory rights"
        }
        LegalSection::Trademarks => {
            "Jrixalo copyright notice, Boreal™ / Jrixalo™ brand and unofficial distributions"
        }
        LegalSection::Security => "Private vulnerability reporting and security process",
        LegalSection::Data => "Live local storage usage, locations and safe cleanup controls",
        LegalSection::Diagnostics => {
            "Sanitised diagnostic report preview, copy and save (never uploaded)"
        }
    }
}

// ==================== Third-Party Licence Explorer ====================

fn build_third_party_page(ctx: &Rc<AppContext>, nav: &Rc<LegalNav>) -> gtk4::Widget {
    let page = PageBuilder::new(LegalSection::ThirdParty.title(), None);

    let data = third_party_license_data();
    let expressions = Rc::new(unique_license_expressions(data));

    let group = plain_pref_group(
        "Third-Party Licence Explorer",
        Some(
            "Offline, searchable licence and attribution data generated reproducibly from Cargo.lock via cargo metadata and bundled with THIRD-PARTY-NOTICES.md. No network access is required.",
        ),
    );
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(16)
        .margin_end(16)
        .build();

    let bundled_count = data.packages.iter().filter(|p| p.bundled).count();
    let system_count = data.packages.iter().filter(|p| !p.bundled).count();
    content.append(
        &gtk4::Label::builder()
            .label(format!(
                "Dataset version {} · Last updated {} · {} packages ({} bundled Rust crates, {} system libraries) · generated from {}",
                data.document_version,
                data.last_updated,
                data.packages.len(),
                bundled_count,
                system_count,
                data.generated_from
            ))
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(90)
            .css_classes(["caption", "dim-label"])
            .build(),
    );

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Search package name, version, SPDX licence, copyright or notes…")
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(
        "Search third-party licences",
    )]);
    content.append(&search_entry);

    // Licence and dependency-type filters (long SPDX expressions are shortened in the
    // selector so they never force the dialog wider than the screen).
    let mut licence_labels = vec!["All licences".to_string()];
    licence_labels.extend(expressions.iter().map(|expr| shorten_label(expr, 36)));
    let licence_strs: Vec<&str> = licence_labels.iter().map(String::as_str).collect();
    let licence_model = gtk4::StringList::new(&licence_strs);
    let licence_dd = gtk4::DropDown::builder()
        .model(&licence_model)
        .selected(0)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .tooltip_text("Filter by exact SPDX licence expression")
        .build();
    licence_dd.update_property(&[gtk4::accessible::Property::Label(
        "Filter by licence expression",
    )]);

    let kind_labels = [
        "All dependency types",
        "Direct dependencies",
        "Transitive dependencies",
        "System libraries",
    ];
    let kind_model = gtk4::StringList::new(&kind_labels);
    let kind_dd = gtk4::DropDown::builder()
        .model(&kind_model)
        .selected(0)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .tooltip_text("Filter by dependency type: direct, transitive or system library")
        .build();
    kind_dd.update_property(&[gtk4::accessible::Property::Label(
        "Filter by dependency type",
    )]);

    let filters_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    let licence_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    licence_col.append(
        &gtk4::Label::builder()
            .label("LICENCE")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    licence_col.append(&licence_dd);
    let kind_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    kind_col.append(
        &gtk4::Label::builder()
            .label("DEPENDENCY TYPE")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    kind_col.append(&kind_dd);
    filters_col.append(&licence_col);
    filters_col.append(&kind_col);
    content.append(&filters_col);

    let results_label = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(90)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&results_label);

    // Alphabetical, keyboard-navigable results list.
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .activate_on_single_click(true)
        .css_classes(["boxed-list"])
        .build();
    list.set_accessible_role(gtk4::AccessibleRole::List);
    list.update_property(&[gtk4::accessible::Property::Label(
        "Third-party packages, sorted alphabetically",
    )]);
    let list_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(160)
        .max_content_height(220)
        .propagate_natural_height(true)
        .child(&list)
        .build();
    content.append(&list_scroll);

    // Detail panel for the selected package.
    let detail_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .margin_top(6)
        .css_classes(["jx-panel"])
        .build();
    let detail_title = gtk4::Label::builder()
        .label("Select a package to view its licence and attribution")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(90)
        .css_classes(["title-3"])
        .build();
    detail_box.append(&detail_title);
    let detail_meta = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(90)
        .css_classes(["caption", "dim-label"])
        .build();
    detail_box.append(&detail_meta);
    let detail_info = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(80)
        .selectable(true)
        .css_classes(["caption", "jx-legal-body"])
        .build();
    detail_box.append(&detail_info);

    let detail_buttons = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .max_children_per_line(3)
        .build();
    let copy_licence_btn = gtk4::Button::builder()
        .label("Copy Licence Text")
        .tooltip_text("Copy the bundled licence text for the selected package")
        .css_classes(["jx-btn-secondary"])
        .build();
    copy_licence_btn.update_property(&[gtk4::accessible::Property::Label(
        "Copy licence text for selected package",
    )]);
    let upstream_btn = gtk4::Button::builder()
        .label("Open Upstream Website")
        .tooltip_text("Open the project's verified upstream website in your browser")
        .css_classes(["jx-btn-secondary"])
        .build();
    upstream_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open upstream website for selected package",
    )]);
    let source_btn = gtk4::Button::builder()
        .label("Open Source Page")
        .tooltip_text("Open the crate source or repository page in your browser")
        .css_classes(["jx-btn-secondary"])
        .build();
    source_btn.update_property(&[gtk4::accessible::Property::Label(
        "Open source page for selected package",
    )]);
    detail_buttons.insert(&copy_licence_btn, -1);
    detail_buttons.insert(&upstream_btn, -1);
    detail_buttons.insert(&source_btn, -1);
    detail_box.append(&detail_buttons);

    detail_box.append(&jx_section_overline("LICENCE TEXT"));
    let licence_text_label = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(100)
        .selectable(true)
        .css_classes(["jx-mono", "jx-legal-body"])
        .build();
    let licence_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(140)
        .max_content_height(190)
        .propagate_natural_height(true)
        .child(&licence_text_label)
        .build();
    detail_box.append(&licence_scroll);
    detail_box.append(
        &gtk4::Label::builder()
            .label("Attribution and copyright notices are preserved per package; identical licence texts are stored once and shared by content identifier.")
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(90)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    content.append(&detail_box);

    group.add(&content);
    page.add(&group);

    let hits: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let selected_pkg: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));

    let update_detail: Rc<dyn Fn(usize)> = {
        let detail_title = detail_title.clone();
        let detail_meta = detail_meta.clone();
        let detail_info = detail_info.clone();
        let licence_text_label = licence_text_label.clone();
        let upstream_btn = upstream_btn.clone();
        let source_btn = source_btn.clone();
        let selected_pkg = Rc::clone(&selected_pkg);
        Rc::new(move |pkg_idx: usize| {
            let Some(pkg) = data.packages.get(pkg_idx) else {
                return;
            };
            selected_pkg.replace(Some(pkg_idx));
            detail_title.set_label(&format!("{} {}", pkg.name, pkg.version));
            let kind_text = match pkg.dependency_kind.as_str() {
                "direct" => "Direct dependency",
                "transitive" => "Transitive dependency",
                "system" => "System library",
                other => other,
            };
            detail_meta.set_label(&format!(
                "SPDX: {} · {} · {}",
                pkg.license,
                kind_text,
                if pkg.bundled {
                    "Bundled in Boreal"
                } else {
                    "System library (not bundled)"
                }
            ));
            let mut info = Vec::new();
            if let Some(url) = pkg.upstream_url.as_deref() {
                info.push(format!("Upstream: {url}"));
            }
            if let Some(url) = pkg.source_url.as_deref() {
                info.push(format!("Source: {url}"));
            }
            if !pkg.source_availability.is_empty() {
                info.push(format!("Source availability: {}", pkg.source_availability));
            }
            if !pkg.copyright_notices.is_empty() {
                info.push(format!("Copyright: {}", pkg.copyright_notices.join("; ")));
            }
            if !pkg.notes.is_empty() {
                info.push(format!("Notes: {}", pkg.notes));
            }
            if info.is_empty() {
                info.push("No additional upstream or attribution metadata recorded.".to_string());
            }
            detail_info.set_label(&info.join("\n"));
            let texts = license_texts_for(pkg);
            let licence_body = if texts.is_empty() {
                "(No licence text file was bundled with this entry; see THIRD-PARTY-NOTICES.md for attribution and licence details.)".to_string()
            } else {
                texts.join("\n\n────────────────────────────\n\n")
            };
            licence_text_label.set_label(&licence_body);
            upstream_btn.set_sensitive(
                pkg.upstream_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://")),
            );
            source_btn.set_sensitive(
                pkg.source_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://")),
            );
        })
    };

    {
        let hits_c = Rc::clone(&hits);
        let update_c = Rc::clone(&update_detail);
        list.connect_row_selected(move |_list, row| {
            if let Some(row) = row {
                let idx = row.index();
                if idx >= 0
                    && let Some(&pkg_idx) = hits_c.borrow().get(idx as usize)
                {
                    update_c(pkg_idx);
                }
            }
        });
    }

    let rebuild: Rc<dyn Fn()> = {
        let list = list.clone();
        let hits = Rc::clone(&hits);
        let results_label = results_label.clone();
        let search_entry = search_entry.clone();
        let licence_dd = licence_dd.clone();
        let kind_dd = kind_dd.clone();
        let expressions = Rc::clone(&expressions);
        let update_detail = Rc::clone(&update_detail);
        let detail_title = detail_title.clone();
        let detail_meta = detail_meta.clone();
        let detail_info = detail_info.clone();
        let licence_text_label = licence_text_label.clone();
        let upstream_btn = upstream_btn.clone();
        let source_btn = source_btn.clone();
        let selected_pkg = Rc::clone(&selected_pkg);
        Rc::new(move || {
            let query = search_entry.text().to_string();
            let licence_idx = licence_dd.selected() as usize;
            let licence_filter = if licence_idx == 0 {
                None
            } else {
                expressions.get(licence_idx - 1).map(String::as_str)
            };
            let kind_filter = match kind_dd.selected() {
                1 => Some("direct"),
                2 => Some("transitive"),
                3 => Some("system"),
                _ => None,
            };
            let filtered = filter_packages(data, &query, licence_filter, kind_filter);
            let indices: Vec<usize> = filtered
                .iter()
                .filter_map(|hit| {
                    data.packages
                        .iter()
                        .position(|cand| std::ptr::eq(*hit, cand))
                })
                .collect();

            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            for &idx in &indices {
                let pkg = &data.packages[idx];
                let row = plain_action_row(
                    &format!("{} {}", pkg.name, pkg.version),
                    Some(&format!(
                        "{} · {} · {}",
                        pkg.license,
                        pkg.dependency_kind,
                        if pkg.bundled { "bundled" } else { "system" }
                    )),
                );
                let icon = if pkg.dependency_kind == "system" {
                    "boreal-library-symbolic"
                } else {
                    "boreal-package-symbolic"
                };
                row.add_prefix(&gtk4::Image::from_icon_name(icon));
                let lic_pill = build_pill(&pkg.license, "pill-muted", Some(&pkg.license));
                lic_pill.set_tooltip_text(Some(&pkg.license));
                row.add_suffix(&lic_pill);
                let (kind_css, kind_label) = match pkg.dependency_kind.as_str() {
                    "direct" => ("pill-tier1", "Direct"),
                    "system" => ("pill-tier3", "System"),
                    _ => ("pill-muted", "Transitive"),
                };
                row.add_suffix(&build_pill(kind_label, kind_css, None));
                list.append(&row);
            }
            hits.replace(indices.clone());
            let query_trim = query.trim();
            results_label.set_label(&format!(
                "{} of {} packages · sorted A–Z{}",
                indices.len(),
                data.packages.len(),
                if query_trim.is_empty() {
                    String::new()
                } else {
                    format!(" · search “{query_trim}”")
                }
            ));

            if indices.is_empty() {
                selected_pkg.replace(None);
                detail_title.set_label("No matching packages");
                detail_meta.set_label(
                    "Try a different search term or clear the licence and dependency filters.",
                );
                detail_info.set_label("");
                licence_text_label.set_label("");
                upstream_btn.set_sensitive(false);
                source_btn.set_sensitive(false);
            } else if let Some(first_row) = list.row_at_index(0) {
                list.select_row(Some(&first_row));
                // Some GTK versions do not emit row-selected when the row was already
                // selected before the rebuild, so update explicitly as well.
                if let Some(&pkg_idx) = indices.first() {
                    update_detail(pkg_idx);
                }
            }
        })
    };

    {
        let rebuild_s = Rc::clone(&rebuild);
        search_entry.connect_search_changed(move |_| rebuild_s());
    }
    {
        let rebuild_l = Rc::clone(&rebuild);
        licence_dd.connect_selected_notify(move |_| rebuild_l());
    }
    {
        let rebuild_k = Rc::clone(&rebuild);
        kind_dd.connect_selected_notify(move |_| rebuild_k());
    }
    {
        let list_c = list.clone();
        search_entry.connect_activate(move |_| {
            if let Some(first) = list_c.row_at_index(0) {
                list_c.select_row(Some(&first));
                first.grab_focus();
            }
        });
    }
    {
        let selected = Rc::clone(&selected_pkg);
        let nav_w = Rc::downgrade(nav);
        copy_licence_btn.connect_clicked(move |btn| {
            let Some(idx) = *selected.borrow() else {
                return;
            };
            let Some(pkg) = data.packages.get(idx) else {
                return;
            };
            let texts = license_texts_for(pkg);
            if texts.is_empty() {
                if let Some(p) = nav_w.upgrade() {
                    p.toast(&format!(
                        "No bundled licence text for {} — see THIRD-PARTY-NOTICES.md",
                        pkg.name
                    ));
                }
                return;
            }
            let joined = texts.join("\n\n────────────────────────────\n\n");
            btn.clipboard().set_text(&joined);
            if let Some(p) = nav_w.upgrade() {
                p.toast(&format!(
                    "Copied licence text for {} to clipboard",
                    pkg.name
                ));
            }
        });
    }
    {
        let selected = Rc::clone(&selected_pkg);
        let ctx_c = Rc::clone(ctx);
        upstream_btn.connect_clicked(move |_| {
            let Some(idx) = *selected.borrow() else {
                return;
            };
            if let Some(pkg) = data.packages.get(idx)
                && let Some(url) = pkg.upstream_url.as_deref()
            {
                confirm_open_external_url(&ctx_c, url);
            }
        });
    }
    {
        let selected = Rc::clone(&selected_pkg);
        let ctx_c = Rc::clone(ctx);
        source_btn.connect_clicked(move |_| {
            let Some(idx) = *selected.borrow() else {
                return;
            };
            if let Some(pkg) = data.packages.get(idx)
                && let Some(url) = pkg.source_url.as_deref()
            {
                confirm_open_external_url(&ctx_c, url);
            }
        });
    }

    rebuild();
    page.finish()
}

// ==================== Data Management Page ====================

fn open_folder_for_path(path: &Path, nav: &LegalNav) {
    let target: PathBuf = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    };
    if !target.exists()
        && let Err(err) = std::fs::create_dir_all(&target)
    {
        nav.toast(&format!("Could not create {}: {err}", target.display()));
        return;
    }
    let uri = gio::File::for_path(&target).uri();
    match gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>) {
        Ok(_) => nav.toast(&format!("Opened {}", target.display())),
        Err(err) => nav.toast(&format!("Could not open folder: {err}")),
    }
}

fn dialog_parent(ctx: &Rc<AppContext>) -> gtk4::Widget {
    ctx.window_widget()
        .unwrap_or_else(|| ctx.nav_view.clone().upcast::<gtk4::Widget>())
}

fn confirm_action(
    ctx: &Rc<AppContext>,
    heading: &str,
    body: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: impl Fn() + 'static,
) {
    let dlg = plain_alert_dialog(heading, body);
    dlg.add_response("cancel", "Cancel");
    dlg.add_response("confirm", confirm_label);
    dlg.set_response_appearance(
        "confirm",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dlg.set_default_response(Some("cancel"));
    dlg.set_close_response("cancel");
    let parent = dialog_parent(ctx);
    dlg.choose(&parent, None::<&gio::Cancellable>, move |resp| {
        if resp == "confirm" {
            on_confirm();
        }
    });
}

fn block_if_active_operations(ctx: &Rc<AppContext>) -> bool {
    if ctx.activity_model.borrow().active_count() == 0 {
        return false;
    }
    let dlg = plain_alert_dialog(
        "Active Operations Are Running",
        "An installation, removal, update, migration or download is currently active. Wait for active operations to finish before clearing local data. Active downloads, pending update data and recovery journals are always preserved.",
    );
    dlg.add_response("close", "Close");
    dlg.set_default_response(Some("close"));
    dlg.set_close_response("close");
    let parent = dialog_parent(ctx);
    dlg.choose(&parent, None::<&gio::Cancellable>, |_| {});
    true
}

fn reset_preferences_to_defaults(ctx: &Rc<AppContext>) {
    {
        let mut settings = ctx.ui_settings.borrow_mut();
        *settings = UiSettings {
            welcome_acknowledged: true,
            ..UiSettings::default()
        };
        let _ = settings.save_for_paths(&ctx.paths);
    }
    ctx.set_color_scheme(UiColorScheme::System);
    ctx.set_status_bar_visible(true);
    if ctx.is_power_mode()
        && let Some(win) = ctx.window()
    {
        let _ = gtk4::prelude::WidgetExt::activate_action(&win, "win.toggle-mode", None);
    }
}

fn build_data_page(ctx: &Rc<AppContext>, nav: &Rc<LegalNav>) -> gtk4::Widget {
    let page = PageBuilder::new(LegalSection::Data.title(), None);

    let stats_group = plain_pref_group(
        "Local Storage",
        Some(
            "Live sizes of Boreal-managed data on this computer. Nothing listed here is uploaded.",
        ),
    );
    let mut metric_labels: Vec<(&'static str, gtk4::Label)> = Vec::new();
    let add_metric = |group: &adw::PreferencesGroup,
                      labels: &mut Vec<(&'static str, gtk4::Label)>,
                      key: &'static str,
                      title: &str,
                      note: &str| {
        let row = plain_action_row(title, Some(note));
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-storage-symbolic"));
        let value = gtk4::Label::builder()
            .label("…")
            .valign(gtk4::Align::Center)
            .css_classes(["jx-mono", "heading"])
            .build();
        row.add_suffix(&value);
        group.add(&row);
        labels.push((key, value));
    };
    add_metric(
        &stats_group,
        &mut metric_labels,
        "total_bytes",
        "Total Boreal Storage",
        "All Boreal-managed cache, state, data and config files",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "catalog_db_bytes",
        "Catalogue Database",
        "Read-only SQLite FTS5 catalog (catalog.*.db, WAL and shared-memory files)",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "icon_cache_bytes",
        "Icon Cache",
        "Cached application icons indexed in the media cache",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "screenshot_cache_bytes",
        "Screenshot Cache",
        "Cached app screenshots and banners indexed in the media cache",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "downloads_bytes",
        "Download Cache",
        "Completed vendor and package downloads under cache/downloads",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "state_db_bytes",
        "Transaction History & State",
        "state.db: transaction journal, recovery steps, media index, pins and masks",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "snapshots_bytes",
        "Snapshot Storage",
        "Flatpak app-data snapshots and migration backups (never removed by cleanup)",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "config_bytes",
        "Config & Preferences",
        "Configuration directory containing ui-settings.json",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "cache_bytes",
        "Cache Directory Total",
        "Catalogue, media and download cache directory total",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "data_bytes",
        "Data Directory Total",
        "Snapshots, migration backups, managed AppImages and other data",
    );
    add_metric(
        &stats_group,
        &mut metric_labels,
        "diagnostic_logs_bytes",
        "Diagnostic Logs",
        "Boreal writes diagnostics to stderr and stores no log files",
    );
    page.add(&stats_group);

    let locations_group = plain_pref_group(
        "Storage Locations",
        Some(
            "Cache, state, data and config locations on this computer. Open Folder never modifies files.",
        ),
    );
    for loc in data_locations(&ctx.paths) {
        let path_text = loc.path.display().to_string();
        let row = plain_action_row(&loc.label, Some(&path_text));
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-folder-symbolic"));
        row.set_title_lines(1);
        let open_btn = gtk4::Button::builder()
            .label("Open Folder")
            .valign(gtk4::Align::Center)
            .tooltip_text(format!("Open {} in your file manager", path_text))
            .build();
        open_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open {} folder",
            loc.label
        ))]);
        {
            let path = loc.path.clone();
            let nav_w = Rc::downgrade(nav);
            open_btn.connect_clicked(move |_| {
                if let Some(n) = nav_w.upgrade() {
                    open_folder_for_path(&path, &n);
                }
            });
        }
        row.add_suffix(&open_btn);
        locations_group.add(&row);
    }
    page.add(&locations_group);

    let maintenance_group = plain_pref_group(
        "Maintenance & Cleanup",
        Some(
            "Every action explains exactly what it removes before you confirm. Installed applications, personal app data (~/.var/app), personal documents, snapshots, rollback information, credentials, active downloads, pending update data and transaction recovery journals are never removed from this panel.",
        ),
    );
    let safety_alert = jx_alert(
        "info",
        "boreal-info-symbolic",
        "Safe Cleanup Boundaries",
        Some(
            "Cleanup is confined to Boreal-managed cache and journal files. Active operations must finish first, database locks are respected, weak symbolic links are never followed, and snapshots are never deleted.",
        ),
    );
    maintenance_group.add(&safety_alert);

    let usage_slot: Rc<RefCell<LocalDataUsage>> = Rc::new(RefCell::new(LocalDataUsage::default()));

    let apply_usage: Rc<dyn Fn(LocalDataUsage)> = {
        let metric_labels = metric_labels.clone();
        let usage_slot = Rc::clone(&usage_slot);
        Rc::new(move |usage| {
            usage_slot.replace(usage.clone());
            for (key, label) in &metric_labels {
                let bytes = match *key {
                    "total_bytes" => usage.total_bytes,
                    "catalog_db_bytes" => usage.catalog_db_bytes,
                    "icon_cache_bytes" => usage.icon_cache_bytes,
                    "screenshot_cache_bytes" => usage.screenshot_cache_bytes,
                    "downloads_bytes" => usage.downloads_bytes,
                    "state_db_bytes" => usage.state_db_bytes,
                    "snapshots_bytes" => usage.snapshots_bytes,
                    "config_bytes" => usage.config_bytes,
                    "cache_bytes" => usage.cache_bytes,
                    "data_bytes" => usage.data_bytes,
                    "diagnostic_logs_bytes" => usage.diagnostic_logs_bytes,
                    _ => 0,
                };
                label.set_label(&format_bytes(bytes));
            }
        })
    };

    let refresh_usage: Rc<dyn Fn()> = {
        let ctx_c = Rc::clone(ctx);
        let apply = Rc::clone(&apply_usage);
        Rc::new(move || {
            let paths = ctx_c.paths.clone();
            let apply_done = Rc::clone(&apply);
            ctx_c.spawn_bg(
                async move {
                    tokio::task::spawn_blocking(move || inspect_local_data(&paths))
                        .await
                        .unwrap_or_default()
                },
                move |usage| apply_done(usage),
            );
        })
    };

    // Clear icon & screenshot media cache.
    {
        let media_dir = ctx.paths.media_cache_dir();
        let row = plain_action_row(
            "Icon & Screenshot Media Cache",
            Some(&format!(
                "Cached remote artwork at {} · images are fetched again on demand",
                media_dir.display()
            )),
        );
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-palette-symbolic"));
        let btn = gtk4::Button::builder()
            .label("Clear Media Cache")
            .valign(gtk4::Align::Center)
            .tooltip_text("Delete cached icon and screenshot images")
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(
            "Clear icon and screenshot media cache",
        )]);
        {
            let ctx_c = Rc::clone(ctx);
            let nav_w = Rc::downgrade(nav);
            let usage_slot = Rc::clone(&usage_slot);
            let refresh = Rc::clone(&refresh_usage);
            let media_dir_c = media_dir.clone();
            btn.connect_clicked(move |_| {
                if block_if_active_operations(&ctx_c) {
                    return;
                }
                let estimate = format_bytes(usage_slot.borrow().media_cache_bytes);
                let body = format!(
                    "This removes cached icon and screenshot images under {} and resets the media cache index. Images are downloaded again when next needed. Installed applications, personal data, snapshots, transaction history and active downloads are not affected.\n\nEstimated reclaimable space: {estimate}.",
                    media_dir_c.display()
                );
                let ctx_d = Rc::clone(&ctx_c);
                let nav_d = nav_w.clone();
                let refresh_d = Rc::clone(&refresh);
                confirm_action(
                    &ctx_c,
                    "Clear Media Cache?",
                    &body,
                    "Clear Media Cache",
                    false,
                    move || {
                        let paths = ctx_d.paths.clone();
                        let nav_done = nav_d.clone();
                        let refresh_done = Rc::clone(&refresh_d);
                        ctx_d.spawn_bg(
                            async move {
                                tokio::task::spawn_blocking(move || clear_media_cache(&paths))
                                    .await
                                    .unwrap_or_else(|e| Err(format!("cleanup task failed: {e}")))
                            },
                            move |res| {
                                refresh_done();
                                if let Some(p) = nav_done.upgrade() {
                                    match res {
                                        Ok(freed) => p.toast(&format!(
                                            "Media cache cleared — {} reclaimed",
                                            format_bytes(freed)
                                        )),
                                        Err(err) => p.toast(&format!("Could not clear media cache: {err}")),
                                    }
                                }
                            },
                        );
                    },
                );
            });
        }
        row.add_suffix(&btn);
        maintenance_group.add(&row);
    }

    // Clear download cache.
    {
        let downloads_dir = ctx.paths.cache_dir.join("downloads");
        let row = plain_action_row(
            "Download Cache",
            Some(&format!(
                "Completed vendor and package downloads at {}",
                downloads_dir.display()
            )),
        );
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-install-symbolic"));
        let btn = gtk4::Button::builder()
            .label("Clear Download Cache")
            .valign(gtk4::Align::Center)
            .tooltip_text("Delete completed downloads under cache/downloads")
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label("Clear download cache")]);
        {
            let ctx_c = Rc::clone(ctx);
            let nav_w = Rc::downgrade(nav);
            let usage_slot = Rc::clone(&usage_slot);
            let refresh = Rc::clone(&refresh_usage);
            let downloads_c = downloads_dir.clone();
            btn.connect_clicked(move |_| {
                if block_if_active_operations(&ctx_c) {
                    return;
                }
                let estimate = format_bytes(usage_slot.borrow().downloads_bytes);
                let body = format!(
                    "This removes completed vendor and package downloads under {}. Installed applications, personal data, snapshots, transaction history and active downloads are not affected.\n\nEstimated reclaimable space: {estimate}.",
                    downloads_c.display()
                );
                let ctx_d = Rc::clone(&ctx_c);
                let nav_d = nav_w.clone();
                let refresh_d = Rc::clone(&refresh);
                confirm_action(
                    &ctx_c,
                    "Clear Download Cache?",
                    &body,
                    "Clear Download Cache",
                    false,
                    move || {
                        let paths = ctx_d.paths.clone();
                        let nav_done = nav_d.clone();
                        let refresh_done = Rc::clone(&refresh_d);
                        ctx_d.spawn_bg(
                            async move {
                                tokio::task::spawn_blocking(move || clear_download_cache(&paths))
                                    .await
                                    .unwrap_or_else(|e| Err(format!("cleanup task failed: {e}")))
                            },
                            move |res| {
                                refresh_done();
                                if let Some(p) = nav_done.upgrade() {
                                    match res {
                                        Ok(freed) => p.toast(&format!(
                                            "Download cache cleared — {} reclaimed",
                                            format_bytes(freed)
                                        )),
                                        Err(err) => p.toast(&format!("Could not clear download cache: {err}")),
                                    }
                                }
                            },
                        );
                    },
                );
            });
        }
        row.add_suffix(&btn);
        maintenance_group.add(&row);
    }

    // Clear finished transaction history (active / staged / recovery entries preserved).
    {
        let row = plain_action_row(
            "Finished Transaction History",
            Some(
                "Completed, cancelled and failed journal entries in state.db; active, staged-reboot and recovery entries are preserved",
            ),
        );
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-history-symbolic"));
        let btn = gtk4::Button::builder()
            .label("Clear Finished History")
            .valign(gtk4::Align::Center)
            .tooltip_text("Delete completed, cancelled and failed transaction journal entries")
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(
            "Clear finished transaction history",
        )]);
        {
            let ctx_c = Rc::clone(ctx);
            let nav_w = Rc::downgrade(nav);
            let usage_slot = Rc::clone(&usage_slot);
            let refresh = Rc::clone(&refresh_usage);
            btn.connect_clicked(move |_| {
                if block_if_active_operations(&ctx_c) {
                    return;
                }
                let estimate = format_bytes(usage_slot.borrow().state_db_bytes);
                let body = format!(
                    "This deletes finished (committed, cancelled and failed) transaction entries from the Boreal journal (state.db). Active transactions, staged-reboot updates and interrupted transactions awaiting recovery are preserved and never deleted. Snapshots, rollback information and rollback metadata are not touched. This cannot be undone.\n\nCurrent state.db size: {estimate} (only finished journal rows are removed; SQLite reuses freed pages)."
                );
                let ctx_d = Rc::clone(&ctx_c);
                let nav_d = nav_w.clone();
                let refresh_d = Rc::clone(&refresh);
                confirm_action(
                    &ctx_c,
                    "Clear Finished Transaction History?",
                    &body,
                    "Clear Finished History",
                    true,
                    move || {
                        let paths = ctx_d.paths.clone();
                        let nav_done = nav_d.clone();
                        let refresh_done = Rc::clone(&refresh_d);
                        ctx_d.spawn_bg(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    clear_terminal_history(&paths)
                                })
                                .await
                                .unwrap_or_else(|e| Err(format!("cleanup task failed: {e}")))
                            },
                            move |res| {
                                refresh_done();
                                if let Some(p) = nav_done.upgrade() {
                                    match res {
                                        Ok(0) => p.toast("No finished transaction entries to clear"),
                                        Ok(count) => p.toast(&format!(
                                            "Cleared {count} finished transaction entr{}",
                                            if count == 1 { "y" } else { "ies" }
                                        )),
                                        Err(err) => p.toast(&format!("Could not clear transaction history: {err}")),
                                    }
                                }
                            },
                        );
                    },
                );
            });
        }
        row.add_suffix(&btn);
        maintenance_group.add(&row);
    }

    // Reset preferences (keeps catalog, history, snapshots and welcome acknowledgement).
    {
        let row = plain_action_row(
            "Reset Preferences",
            Some("Restore appearance, workspace, search and sync preferences to defaults"),
        );
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-sliders-symbolic"));
        let btn = gtk4::Button::builder()
            .label("Reset Preferences")
            .valign(gtk4::Align::Center)
            .tooltip_text("Reset interface and sync preferences to defaults")
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(
            "Reset Boreal preferences to defaults",
        )]);
        {
            let ctx_c = Rc::clone(ctx);
            let nav_w = Rc::downgrade(nav);
            let refresh = Rc::clone(&refresh_usage);
            btn.connect_clicked(move |_| {
                let ctx_d = Rc::clone(&ctx_c);
                let nav_d = nav_w.clone();
                let refresh_d = Rc::clone(&refresh);
                confirm_action(
                    &ctx_c,
                    "Reset Preferences?",
                    "This resets Boreal's interface and sync preferences (colour scheme, status bar, power mode, Explore landing tab, search libraries and auto-sync) to defaults. It does not remove the catalog, transaction history, snapshots, downloads, installed software or the welcome-screen acknowledgement.",
                    "Reset Preferences",
                    false,
                    move || {
                        reset_preferences_to_defaults(&ctx_d);
                        refresh_d();
                        if let Some(p) = nav_d.upgrade() {
                            p.toast("Preferences reset to defaults");
                        }
                    },
                );
            });
        }
        row.add_suffix(&btn);
        maintenance_group.add(&row);
    }

    // Restore first-launch welcome screen.
    {
        let row = plain_action_row(
            "Restore First-Launch Welcome",
            Some(
                "Show the first-launch welcome screen again once. Does not change preferences or data",
            ),
        );
        row.add_prefix(&gtk4::Image::from_icon_name("boreal-logo-symbolic"));
        let btn = gtk4::Button::builder()
            .label("Show Welcome")
            .valign(gtk4::Align::Center)
            .tooltip_text("Replay the first-launch welcome screen")
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(
            "Restore and show first-launch welcome screen",
        )]);
        {
            let ctx_c = Rc::clone(ctx);
            btn.connect_clicked(move |_| {
                {
                    let mut settings = ctx_c.ui_settings.borrow_mut();
                    settings.welcome_acknowledged = false;
                    let _ = settings.save_for_paths(&ctx_c.paths);
                }
                open_welcome_dialog(&ctx_c);
            });
        }
        row.add_suffix(&btn);
        maintenance_group.add(&row);
    }

    let diag_row = plain_action_row(
        "Diagnostics & Export",
        Some("Preview, copy or save a sanitised diagnostic report (never uploaded automatically)"),
    );
    diag_row.add_prefix(&gtk4::Image::from_icon_name("boreal-doctor-symbolic"));
    diag_row.set_activatable(true);
    diag_row.add_suffix(&gtk4::Image::from_icon_name(
        "boreal-chevron-right-symbolic",
    ));
    {
        let nav_w = Rc::downgrade(nav);
        diag_row.connect_activated(move |_| {
            if let Some(n) = nav_w.upgrade() {
                n.show_section(LegalSection::Diagnostics);
            }
        });
    }
    maintenance_group.add(&diag_row);
    page.add(&maintenance_group);

    refresh_usage();
    page.finish()
}

// ==================== Diagnostics & Export Page ====================

/// Build the raw local diagnostic report (contains paths that are sanitised before display).
fn build_raw_diagnostic_report(ctx: &Rc<AppContext>) -> String {
    let settings = ctx.ui_settings.borrow().clone();
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("boreal-gui {}", env!("CARGO_PKG_VERSION")));
    lines.push(format!("boreal-cli {}", env!("CARGO_PKG_VERSION")));
    lines.push(format!(
        "gtk_version: {}.{}.{}",
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version()
    ));
    lines.push(format!(
        "adw_version: {}.{}.{}",
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version()
    ));
    lines.push(format!("gpu_policy: {:?}", ctx.gpu_decision));
    lines.push(format!("view_mode: {:?}", ctx.view_mode.get()));
    lines.push(format!("color_scheme: {:?}", settings.color_scheme));
    lines.push(format!(
        "boreald_session_active: {}",
        ctx.daemon_active.get()
    ));
    lines.push(format!(
        "active_jobs: {}",
        ctx.activity_model.borrow().active_count()
    ));
    lines.push(format!("config_dir: {}", ctx.paths.config_dir.display()));
    lines.push(format!("cache_dir: {}", ctx.paths.cache_dir.display()));
    lines.push(format!("state_dir: {}", ctx.paths.state_dir.display()));
    lines.push(format!("data_dir: {}", ctx.paths.data_dir.display()));
    match ctx.catalog.borrow().as_ref().and_then(|db| {
        db.catalog_stats()
            .ok()
            .map(|s| (db.generation().unwrap_or(0), s))
    }) {
        Some((generation, stats)) => {
            lines.push(format!("catalog_generation: g{generation}"));
            lines.push(format!("apps_indexed: {}", stats.apps_count));
            lines.push(format!("packages_indexed: {}", stats.packages_count));
            lines.push(format!("binaries_indexed: {}", stats.binaries_count));
            lines.push(format!("updatable_apps: {}", stats.updatable_apps_count));
        }
        None => lines.push("catalog_generation: unsynced".to_string()),
    }
    if let Some(host) = ctx.host_profile.borrow().as_ref() {
        lines.push(format!("host_os: {} {}", host.os_name, host.version_id));
        lines.push(format!("host_arch: {}", host.arch));
        lines.push(format!("host_mode: {:?}", host.mode));
        lines.push(format!("host_desktop: {}", host.desktop));
        lines.push(format!("host_wayland: {}", host.is_wayland));
    } else {
        lines.push("host_profile: not probed yet".to_string());
    }
    lines.join("\n")
}

/// Sanitised diagnostic report shown, copied and saved by default.
pub fn build_sanitised_diagnostic_report(ctx: &Rc<AppContext>) -> String {
    sanitize_diagnostics(&build_raw_diagnostic_report(ctx))
}

fn build_diagnostics_page(ctx: &Rc<AppContext>, nav: &Rc<LegalNav>) -> gtk4::Widget {
    let page = PageBuilder::new(LegalSection::Diagnostics.title(), None);

    let group = plain_pref_group(
        "Diagnostic Export",
        Some(
            "Privacy-preserving diagnostics are sanitised by default before preview, copy or save. Boreal never uploads diagnostic reports.",
        ),
    );
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(16)
        .margin_end(16)
        .build();

    content.append(&contextual_notice_alert(
        ContextualNoticeKind::DiagnosticExport,
    ));
    content.append(
        &gtk4::Label::builder()
            .label("Included: Boreal GUI/CLI versions, GTK and Libadwaita versions, graphics policy, view mode, colour scheme, daemon status, active job count, host OS/version/architecture/mode/desktop/session, catalog counts and local data paths.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .max_width_chars(90)
            .css_classes(["jx-editorial"])
            .build(),
    );
    content.append(
        &gtk4::Label::builder()
            .label("Automatically redacted: usernames and home paths, hostnames, IP and MAC addresses, hardware serials and unique device IDs, authentication tokens, API keys, session cookies, credentials, sensitive environment values, private repository URLs and sensitive URL query parameters. Raw unsanitised reports are never exposed, copied or saved.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .max_width_chars(90)
            .css_classes(["jx-editorial"])
            .build(),
    );

    content.append(&jx_section_overline("SANITISED PREVIEW (DEFAULT)"));
    let report = Rc::new(build_sanitised_diagnostic_report(ctx));
    let preview_label = gtk4::Label::builder()
        .label(report.as_str())
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(100)
        .selectable(true)
        .css_classes(["jx-mono", "jx-legal-code"])
        .build();
    let preview_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(200)
        .max_content_height(280)
        .propagate_natural_height(true)
        .child(&preview_label)
        .build();
    content.append(&preview_scroll);

    let buttons = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let copy_btn = gtk4::Button::builder()
        .label("Copy Sanitised Report")
        .tooltip_text("Copy the sanitised diagnostic report to the clipboard")
        .css_classes(["jx-btn-secondary"])
        .build();
    copy_btn.update_property(&[gtk4::accessible::Property::Label(
        "Copy sanitised diagnostic report",
    )]);
    let save_btn = gtk4::Button::builder()
        .label("Save Sanitised Report…")
        .tooltip_text("Save the sanitised diagnostic report to a text file")
        .css_classes(["jx-btn-secondary"])
        .build();
    save_btn.update_property(&[gtk4::accessible::Property::Label(
        "Save sanitised diagnostic report",
    )]);
    buttons.append(&copy_btn);
    buttons.append(&save_btn);
    content.append(&buttons);

    let status_label = gtk4::Label::builder()
        .label("Preview is sanitised. Nothing is uploaded.")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(90)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&status_label);

    {
        let report_c = Rc::clone(&report);
        let status_w = status_label.downgrade();
        let nav_w = Rc::downgrade(nav);
        copy_btn.connect_clicked(move |btn| {
            btn.clipboard().set_text(report_c.as_str());
            if let Some(l) = status_w.upgrade() {
                l.set_label("Copied sanitised diagnostic report to clipboard.");
            }
            if let Some(p) = nav_w.upgrade() {
                p.toast("Copied sanitised diagnostic report");
            }
        });
    }
    {
        let ctx_c = Rc::clone(ctx);
        let report_c = Rc::clone(&report);
        let status_w = status_label.downgrade();
        let nav_w = Rc::downgrade(nav);
        save_btn.connect_clicked(move |_| {
            let dlg = gtk4::FileDialog::builder()
                .title("Save Sanitised Diagnostic Report")
                .initial_name("boreal-diagnostics.txt")
                .modal(true)
                .build();
            let win = ctx_c.window();
            let report_cb = Rc::clone(&report_c);
            let status_done = status_w.clone();
            let nav_done = nav_w.clone();
            dlg.save(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    match std::fs::write(&path, report_cb.as_bytes()) {
                        Ok(()) => {
                            if let Some(l) = status_done.upgrade() {
                                l.set_label(&format!(
                                    "Saved sanitised report to {}",
                                    path.display()
                                ));
                            }
                            if let Some(p) = nav_done.upgrade() {
                                p.toast("Saved sanitised diagnostic report");
                            }
                        }
                        Err(err) => {
                            if let Some(l) = status_done.upgrade() {
                                l.set_label(&format!("Could not save report: {err}"));
                            }
                        }
                    }
                }
            });
        });
    }

    group.add(&content);
    page.add(&group);
    page.finish()
}

// ==================== Welcome Screen ====================

fn open_section_from_welcome(ctx: &Rc<AppContext>, section: LegalSection) {
    open_legal_centre_dialog(ctx, Some(section.id()));
}

/// Lightweight first-launch welcome dialog. No compulsory checkboxes, no forced licence
/// acceptance, no accounts, no marketing consent, and no network activity of its own.
pub fn open_welcome_dialog(ctx: &Rc<AppContext>) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .margin_top(24)
        .margin_bottom(20)
        .margin_start(26)
        .margin_end(26)
        .build();
    body.set_accessible_role(gtk4::AccessibleRole::Group);
    body.update_property(&[gtk4::accessible::Property::Label("Welcome to Boreal")]);

    let emblem = gtk4::Image::builder()
        .icon_name("dev.boreal.Store")
        .pixel_size(84)
        .halign(gtk4::Align::Center)
        .build();
    body.append(&emblem);

    let title_lbl = gtk4::Label::builder()
        .label("Welcome to Boreal")
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .css_classes(["title-1"])
        .build();
    body.append(&title_lbl);

    let tagline = gtk4::Label::builder()
        .label("Your software, under your control.")
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .css_classes(["title-3"])
        .build();
    body.append(&tagline);

    let text_a = gtk4::Label::builder()
        .label("Boreal is free and open-source software developed by Jrixalo and its contributors.")
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(56)
        .css_classes(["jx-legal-body"])
        .build();
    body.append(&text_a);

    let text_b = gtk4::Label::builder()
        .label("Boreal connects to software repositories and external providers to discover, install and update applications. Third-party applications may have their own licences and privacy policies.")
        .halign(gtk4::Align::Center)
        .justify(gtk4::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(56)
        .css_classes(["jx-legal-body"])
        .build();
    body.append(&text_b);

    let links_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk4::Align::Center)
        .homogeneous(true)
        .margin_top(4)
        .build();
    for (label, section) in [
        ("Privacy Policy", LegalSection::Privacy),
        ("Software Licence", LegalSection::License),
        ("Legal Notices", LegalSection::Overview),
    ] {
        let btn = gtk4::Button::builder()
            .label(label)
            .tooltip_text(format!("Open {} in Legal & Privacy", section.title()))
            .css_classes(["flat"])
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open {}",
            section.title()
        ))]);
        let ctx_c = Rc::clone(ctx);
        btn.connect_clicked(move |_| open_section_from_welcome(&ctx_c, section));
        links_box.append(&btn);
    }
    body.append(&links_box);

    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(12)
        .margin_start(20)
        .margin_end(20)
        .build();
    let get_started_btn = gtk4::Button::builder()
        .label("Get Started")
        .css_classes(["suggested-action"])
        .build();
    get_started_btn
        .update_property(&[gtk4::accessible::Property::Label("Get Started with Boreal")]);
    footer.append(&get_started_btn);

    let header = adw::HeaderBar::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    toolbar.add_bottom_bar(&footer);

    let dialog = adw::Dialog::builder()
        .title("Welcome to Boreal")
        .content_width(540)
        .follows_content_size(true)
        .child(&toolbar)
        .build();
    dialog.add_css_class("jx");

    {
        let dlg_w = dialog.downgrade();
        get_started_btn.connect_clicked(move |_| {
            if let Some(d) = dlg_w.upgrade() {
                d.close();
            }
        });
    }
    {
        let ctx_c = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_c.acknowledge_welcome();
        });
    }

    let parent = ctx.window_widget();
    dialog.present(parent.as_ref());
}

// ==================== Legal & Privacy Centre Dialog ====================

/// Build one page of the Legal & Privacy centre on demand.
fn build_legal_section_page(
    ctx: &Rc<AppContext>,
    nav: &Rc<LegalNav>,
    section: LegalSection,
) -> gtk4::Widget {
    match section {
        LegalSection::Overview => build_overview_page(ctx, nav),
        LegalSection::Privacy => build_document_page(ctx, nav, &DOC_PRIVACY),
        LegalSection::Terms => build_document_page(ctx, nav, &DOC_TERMS),
        LegalSection::License => build_document_page(ctx, nav, &DOC_LICENSE),
        LegalSection::ThirdParty => build_third_party_page(ctx, nav),
        LegalSection::Disclaimer => build_document_page(ctx, nav, &DOC_DISCLAIMER),
        LegalSection::Trademarks => build_document_page(ctx, nav, &DOC_TRADEMARKS),
        LegalSection::Security => build_document_page(ctx, nav, &DOC_SECURITY),
        LegalSection::Data => build_data_page(ctx, nav),
        LegalSection::Diagnostics => build_diagnostics_page(ctx, nav),
    }
}

/// Open the Legal & Privacy centre, optionally starting on a specific section page.
pub fn open_legal_centre_dialog(ctx: &Rc<AppContext>, initial_section: Option<&str>) {
    let body_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .vexpand(true)
        .build();

    // Left navigation rail (native ListBox, keyboard navigable).
    let sidebar_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .build();
    sidebar_list.set_accessible_role(gtk4::AccessibleRole::List);
    sidebar_list.update_property(&[gtk4::accessible::Property::Label(
        "Legal and privacy sections",
    )]);
    for section in LegalSection::ALL {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(10)
            .margin_end(8)
            .build();
        row_box.append(
            &gtk4::Image::builder()
                .icon_name(section.icon())
                .pixel_size(16)
                .valign(gtk4::Align::Center)
                .build(),
        );
        let lbl = gtk4::Label::builder()
            .label(section.title())
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .hexpand(true)
            .build();
        lbl.update_property(&[gtk4::accessible::Property::Label(section.title())]);
        row_box.append(&lbl);
        let row = gtk4::ListBoxRow::builder().child(&row_box).build();
        row.set_activatable(true);
        row.set_tooltip_text(Some(section_description(section)));
        sidebar_list.append(&row);
    }
    let sidebar_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .width_request(250)
        .hexpand(false)
        .vexpand(true)
        .child(&sidebar_list)
        .build();
    sidebar_scroll.add_css_class("jx-legal-sidebar");
    body_row.append(&sidebar_scroll);

    let content_stack = gtk4::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .transition_type(gtk4::StackTransitionType::None)
        .hexpand(true)
        .vexpand(true)
        .build();
    body_row.append(&content_stack);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&body_row));

    let header = adw::HeaderBar::new();
    let window_title = adw::WindowTitle::new(
        "Legal & Privacy",
        "Policies, licences, data controls & diagnostics",
    );
    header.set_title_widget(Some(&window_title));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&toast_overlay));

    let dialog = adw::Dialog::builder()
        .title("Legal & Privacy")
        .content_width(1000)
        .content_height(700)
        .child(&toolbar)
        .build();
    dialog.add_css_class("jx");

    let nav = LegalNav::new(toast_overlay);

    // Pages are built lazily and cached; only the visible page is attached to the stack.
    let pages_cache: Rc<RefCell<std::collections::HashMap<&'static str, gtk4::Widget>>> =
        Rc::new(RefCell::new(std::collections::HashMap::new()));
    let nav_guard = Rc::new(RefCell::new(false));

    let show_page: SectionHandler = {
        let ctx_c = Rc::clone(ctx);
        let nav_c = Rc::clone(&nav);
        let stack = content_stack.clone();
        let sidebar = sidebar_list.clone();
        let cache = Rc::clone(&pages_cache);
        let guard = Rc::clone(&nav_guard);
        Rc::new(move |section: LegalSection| {
            let page = {
                let mut cache_mut = cache.borrow_mut();
                if let Some(existing) = cache_mut.get(section.id()) {
                    existing.clone()
                } else {
                    let built = build_legal_section_page(&ctx_c, &nav_c, section);
                    cache_mut.insert(section.id(), built.clone());
                    built
                }
            };
            if let Some(current) = stack.visible_child() {
                if current == page {
                    // Already displayed; still sync sidebar selection.
                } else {
                    stack.remove(&current);
                    stack.add_child(&page);
                    stack.set_visible_child(&page);
                }
            } else {
                stack.add_child(&page);
                stack.set_visible_child(&page);
            }
            if let Some(idx) = LegalSection::ALL.iter().position(|s| *s == section)
                && let Some(row) = sidebar.row_at_index(idx as i32)
            {
                *guard.borrow_mut() = true;
                sidebar.select_row(Some(&row));
                *guard.borrow_mut() = false;
            }
        })
    };
    *nav.show_section.borrow_mut() = Some(Rc::clone(&show_page));

    {
        let show_c = Rc::clone(&show_page);
        let guard = Rc::clone(&nav_guard);
        sidebar_list.connect_row_selected(move |_list, row| {
            if *guard.borrow() {
                return;
            }
            if let Some(row) = row {
                let idx = row.index();
                if idx >= 0
                    && let Some(section) = LegalSection::ALL.get(idx as usize)
                {
                    show_c(*section);
                }
            }
        });
    }

    let start = initial_section
        .and_then(canonical_legal_section)
        .unwrap_or(LegalSection::Overview);
    show_page(start);

    let parent = ctx.window_widget();
    dialog.present(parent.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_parser_handles_headings_paragraphs_lists_and_rules() {
        let md = "# Title\n\n\
Paragraph line one\ncontinues here.\n\n\
## Section\n\n\
- First **bold** item\n\
- Second item with [link](https://example.org)\n\n\
---\n\n\
> A quote\n\n\
```\ncode block\n```\n\n\
Version: 1.0  \nUpdated: 2026-12-23\n";
        let blocks = parse_markdown_blocks(md);
        assert!(matches!(&blocks[0], MdBlock::Heading { level: 1, text } if text == "Title"));
        assert!(
            matches!(&blocks[1], MdBlock::Paragraph { text } if text == "Paragraph line one continues here.")
        );
        assert!(matches!(&blocks[2], MdBlock::Heading { level: 2, text } if text == "Section"));
        assert!(
            matches!(&blocks[3], MdBlock::Bullet { text } if text.contains("First **bold** item"))
        );
        assert!(matches!(&blocks[4], MdBlock::Bullet { text } if text.contains("link")));
        assert!(matches!(&blocks[5], MdBlock::Rule));
        assert!(matches!(&blocks[6], MdBlock::Quote { text } if text == "A quote"));
        assert!(matches!(&blocks[7], MdBlock::Code { text } if text == "code block"));
        assert!(
            matches!(&blocks[8], MdBlock::Paragraph { text } if text == "Version: 1.0\nUpdated: 2026-12-23")
        );
    }

    #[test]
    fn inline_markdown_produces_safe_pango_markup() {
        let markup = inline_markdown_to_pango(
            "Use **bold** and `code` with [site](https://example.org) & <tag>",
        );
        assert!(markup.contains("<b>bold</b>"));
        assert!(markup.contains("<tt>code</tt>"));
        assert!(markup.contains("<a href=\"https://example.org\">site</a>"));
        assert!(markup.contains("&amp; &lt;tag&gt;"));
        // Non-http scheme links are rendered as plain text, never as clickable links.
        let unsafe_markup = inline_markdown_to_pango("[click](javascript:alert(1))");
        assert!(!unsafe_markup.contains("<a "));
        assert!(unsafe_markup.contains("click"));
        // Unclosed markers never infinite-loop.
        assert_eq!(inline_markdown_to_pango("**unclosed"), "**unclosed");
    }

    #[test]
    fn legal_section_aliases_resolve_to_canonical_pages() {
        assert_eq!(
            canonical_legal_section("privacy-policy"),
            Some(LegalSection::Privacy)
        );
        assert_eq!(
            canonical_legal_section("terms-of-use"),
            Some(LegalSection::Terms)
        );
        assert_eq!(
            canonical_legal_section("software-license"),
            Some(LegalSection::License)
        );
        assert_eq!(
            canonical_legal_section("licences"),
            Some(LegalSection::ThirdParty)
        );
        assert_eq!(
            canonical_legal_section("warranty-and-disclaimers"),
            Some(LegalSection::Disclaimer)
        );
        assert_eq!(
            canonical_legal_section("copyright"),
            Some(LegalSection::Trademarks)
        );
        assert_eq!(
            canonical_legal_section("security-reporting"),
            Some(LegalSection::Security)
        );
        assert_eq!(
            canonical_legal_section("data-management"),
            Some(LegalSection::Data)
        );
        assert_eq!(
            canonical_legal_section("diagnostics"),
            Some(LegalSection::Diagnostics)
        );
        assert_eq!(canonical_legal_section(""), Some(LegalSection::Overview));
        assert_eq!(canonical_legal_section("does-not-exist"), None);
        // Every section has a unique id and no empty metadata.
        let mut ids: Vec<&str> = LegalSection::ALL.iter().map(|s| s.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), LegalSection::ALL.len());
        for s in LegalSection::ALL {
            assert!(!s.title().is_empty());
            assert!(!s.icon().is_empty());
            assert!(!section_description(s).is_empty());
        }
    }

    #[test]
    fn legal_document_pages_use_bundled_documents_with_versions() {
        for doc in [
            &DOC_PRIVACY,
            &DOC_TERMS,
            &DOC_LICENSE,
            &DOC_DISCLAIMER,
            &DOC_TRADEMARKS,
            &DOC_SECURITY,
        ] {
            assert_eq!(doc.version, LEGAL_DOCUMENT_VERSION);
            assert_eq!(doc.last_updated, LEGAL_LAST_UPDATED);
            assert!(!document_text(doc).is_empty());
            assert!(
                source_document_url(doc.source_path)
                    .starts_with("https://github.com/Jrixalo/boreal/blob/main/")
            );
        }
    }

    #[test]
    fn plaintext_license_search_filters_lines_and_preserves_full_text() {
        let tmp = gtk4::init().is_ok();
        let _ = tmp;
        let gpl = document_text(&DOC_LICENSE);
        assert!(gpl.starts_with("                    GNU GENERAL PUBLIC LICENSE"));
        assert!(gpl.contains("Version 3, 29 June 2007"));
        // Search logic itself is unit-tested via the pure results formatter.
        assert!(search_results_label("", 10, 10, true).contains("Full authoritative English text"));
        assert!(
            search_results_label("warranty", 3, 10, false).contains("3 matching section(s) of 10")
        );
        assert!(search_results_label("zzz", 0, 10, false).contains("No matches"));
    }

    #[test]
    fn sanitised_diagnostic_report_redacts_synthetic_paths_and_tokens() {
        let raw = "boreal-gui 0.3.6\nconfig_dir: /home/alice/.config/boreal\nhostname: alice-laptop\ntoken: ghp_1234567890abcdefghijklmnop\nurl: https://example.org/x?token=supersecret&page=2\n";
        let sanitised = sanitize_diagnostics(raw);
        assert!(!sanitised.contains("alice"));
        assert!(!sanitised.contains("alice-laptop"));
        assert!(!sanitised.contains("ghp_1234567890"));
        assert!(!sanitised.contains("supersecret"));
        assert!(sanitised.contains("/home/[user]/.config/boreal"));
        assert!(sanitised.contains("page=2"));
    }
}
