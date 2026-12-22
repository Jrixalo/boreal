// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-DOM pure-Rust streaming AppStream XML parser.
//!
//! Designed and verified against the live Fedora 45 AppStream corpus (~65+ MiB uncompressed):
//! - Auto-detects plain `.xml`, `.xml.gz` (`flate2`), and `.xml.zst` (`zstd`) streams.
//! - Reuses a single event buffer and skips non-matching `xml:lang` subtrees zero-allocation
//!   via `quick_xml::Reader::read_to_end_into`.
//! - Explicitly distinguishes untagged `C` elements from localized `xml:lang` tags so
//!   out-of-order XML (e.g., Flathub `org.gimp.GIMP` placing `xml:lang="ar"` first) never
//!   corrupts canonical English or active-locale names.
//! - Collects `<component merge="append|replace|remove">` entries separately for Pass 2
//!   application onto base components by normalized ID without creating phantom apps.
//! - Unescapes all XML entities (`Event::GeneralRef`, `Event::Text`, attributes) and converts
//!   nested `<description>` HTML (`<p>`, `<ul>`, `<ol>`, `<li>`, `<em>`, `<code>`, `<heading>`)
//!   with per-element `xml:lang` filtering into clean Markdown.
//! - Hardened against hostile XML: max nesting depth `32`, max single text node `64 KiB`,
//!   zero DTD entity expansion, and graceful per-component skip on malformed XML.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};

use boreal_core::{AppKind, InstallScope, ScreenshotAsset, SourceKind, strip_desktop_suffix};
use flate2::read::MultiGzDecoder;
use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, Event};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::AppStreamError;

/// Maximum allowed XML element nesting depth before rejecting a component.
pub const MAX_NESTING_DEPTH: usize = 32;

/// Maximum allowed size of a single text node (in bytes) before rejecting a component.
pub const MAX_TEXT_NODE_BYTES: usize = 64 * 1024;

/// 3-tag active locale priority chain (e.g. `["en_us", "en", "c"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleChain {
    /// Original human-readable tags in priority order (e.g. `["en_US", "en", "C"]`).
    tags: Vec<String>,
    /// Normalized lowercase underscore tags for matching (e.g. `["en_us", "en", "c"]`).
    norm_tags: Vec<String>,
    /// Index of `"c"` in `norm_tags`.
    c_rank: usize,
}

impl Default for LocaleChain {
    fn default() -> Self {
        Self::from_locale("en_US")
    }
}

impl LocaleChain {
    /// Build a locale chain from POSIX environment variables (`LC_ALL`, `LC_MESSAGES`, `LANG`).
    pub fn from_env() -> Self {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Self::from_locale(trimmed);
                }
            }
        }
        Self::default()
    }

    /// Build a 3-tag priority chain from a locale string such as `"en_US.UTF-8"`,
    /// `"fr_FR"`, `"pt-BR"`, `"zh_CN@euro"`, or `"C"`.
    pub fn from_locale(locale: &str) -> Self {
        let base = locale
            .trim()
            .split('.')
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("")
            .trim();

        let mut tags = Vec::with_capacity(3);
        let mut norm_tags = Vec::with_capacity(3);

        let mut push_unique = |display: String| {
            let norm = normalize_lang_tag(&display);
            if !norm.is_empty() && !norm_tags.contains(&norm) {
                tags.push(display);
                norm_tags.push(norm);
            }
        };

        if !base.is_empty()
            && !base.eq_ignore_ascii_case("C")
            && !base.eq_ignore_ascii_case("POSIX")
        {
            let canonical = base.replace('-', "_");
            push_unique(canonical.clone());
            if let Some((lang, _rest)) = canonical.split_once('_')
                && !lang.is_empty()
            {
                push_unique(lang.to_string());
            }
        }

        push_unique("C".to_string());
        let c_rank = norm_tags.len().saturating_sub(1);

        Self {
            tags,
            norm_tags,
            c_rank,
        }
    }

    /// Priority-ordered display tags (e.g. `["en_US", "en", "C"]`).
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Primary tag string for storage / telemetry (e.g. `"en_US"` or `"C"`).
    pub fn primary_tag(&self) -> &str {
        self.tags.first().map(String::as_str).unwrap_or("C")
    }

    /// Return the match rank (0 = highest priority) if `lang` is accepted by this chain.
    /// `None` means the element is untagged (`C` fallback), which always returns `Some(c_rank)`.
    #[inline]
    pub fn rank(&self, lang: Option<&str>) -> Option<usize> {
        let Some(raw) = lang else {
            return Some(self.c_rank);
        };
        self.rank_bytes(raw.as_bytes())
    }

    /// Zero-allocation byte-slice locale matching (stack-normalizes ASCII `-` -> `_` lowercase).
    #[inline]
    pub fn rank_bytes(&self, raw: &[u8]) -> Option<usize> {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return Some(self.c_rank);
        }
        if trimmed.len() <= 32 {
            let mut stack = [0u8; 32];
            for (dst, &b) in stack.iter_mut().zip(trimmed.iter()) {
                *dst = if b == b'-' {
                    b'_'
                } else {
                    b.to_ascii_lowercase()
                };
            }
            let norm = &stack[..trimmed.len()];
            return self.norm_tags.iter().position(|t| t.as_bytes() == norm);
        }
        let s = std::str::from_utf8(trimmed).ok()?;
        let norm = normalize_lang_tag(s);
        self.norm_tags.iter().position(|t| t == &norm)
    }

    /// Rank of untagged `C` elements.
    #[inline]
    pub fn c_rank(&self) -> usize {
        self.c_rank
    }
}

#[inline]
fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Zero-allocation result of inspecting an element's `xml:lang` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LangMatch {
    Untagged(usize),
    Matched(usize),
    Skip,
}

/// Stack-backed XML tag name avoiding heap allocation for all standard AppStream tags (<= 32 B).
enum TagBuf {
    Inline([u8; 32], usize),
    Heap(Vec<u8>),
}

impl TagBuf {
    #[inline]
    fn from_slice(src: &[u8]) -> Self {
        if src.len() <= 32 {
            let mut arr = [0u8; 32];
            arr[..src.len()].copy_from_slice(src);
            Self::Inline(arr, src.len())
        } else {
            Self::Heap(src.to_vec())
        }
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline(arr, len) => &arr[..*len],
            Self::Heap(v) => v.as_slice(),
        }
    }
}

#[inline]
fn normalize_lang_tag(tag: &str) -> String {
    tag.trim()
        .chars()
        .map(|c| {
            if c == '-' {
                '_'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

/// Options controlling streaming AppStream parsing for a catalog file.
#[derive(Debug, Clone)]
pub struct ParseOptions {
    /// Authoritative origin key (e.g., `"fedora"`, `"flathub"`, `"fedora-testing"`).
    /// Never overwritten by XML `<components origin="flatpak">`.
    pub origin: String,
    pub source_kind: SourceKind,
    pub scope: InstallScope,
    pub locale: LocaleChain,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            origin: "unknown".to_string(),
            source_kind: SourceKind::Rpm,
            scope: InstallScope::System,
            locale: LocaleChain::default(),
        }
    }
}

/// Merge operation kind from `<component merge="append|replace|remove">`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeKind {
    Append,
    Replace,
    Remove,
}

impl MergeKind {
    fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "append" => Some(Self::Append),
            "replace" => Some(Self::Replace),
            "remove" => Some(Self::Remove),
            _ => None,
        }
    }
}

/// Icon source kind from `<icon type="cached|remote|stock|local">`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconKind {
    Cached,
    Remote,
    Stock,
    Local,
}

impl IconKind {
    fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "cached" => Some(Self::Cached),
            "remote" => Some(Self::Remote),
            "stock" => Some(Self::Stock),
            "local" => Some(Self::Local),
            _ => None,
        }
    }
}

/// Parsed `<icon>` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconAsset {
    pub kind: IconKind,
    pub value: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub scale: Option<u32>,
}

/// Parsed `<bundle type="flatpak">` metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakBundle {
    pub ref_string: String,
    pub runtime: Option<String>,
    pub sdk: Option<String>,
}

/// Parsed `<provides>` metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidesInfo {
    pub binaries: Vec<String>,
    pub ids: Vec<String>,
    pub mediatypes: Vec<String>,
    pub libraries: Vec<String>,
    pub dbus_services: Vec<String>,
}

/// Parsed `<url type="...">` links.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentUrls {
    pub homepage: Option<String>,
    pub bugtracker: Option<String>,
    pub vcs_browser: Option<String>,
    pub donation: Option<String>,
    pub help: Option<String>,
    pub translate: Option<String>,
    pub contribute: Option<String>,
    pub contact: Option<String>,
    pub faq: Option<String>,
}

/// Parsed `<release>` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub timestamp: Option<i64>,
    pub date: Option<String>,
    pub url: Option<String>,
    pub description_md: Option<String>,
}

/// Parsed `<content_rating type="oars-1.1">` metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentRating {
    pub rating_type: String,
    pub attributes: BTreeMap<String, String>,
}

/// Fully extracted AppStream `<component>` metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStreamComponent {
    pub id: String,
    pub kind: AppKind,
    pub raw_type: Option<String>,
    /// Authoritative origin (never blindly trusted from XML `origin="flatpak"`).
    pub origin: String,
    pub source_kind: SourceKind,
    pub scope: InstallScope,
    /// Active-locale display name (falling back to `name_en`).
    pub name: String,
    /// Explicit untagged `C` fallback name (never overwritten by out-of-order localized tags).
    pub name_en: String,
    /// Active-locale summary (falling back to `summary_en`).
    pub summary: String,
    /// Explicit untagged `C` fallback summary.
    pub summary_en: String,
    /// Rendered Markdown description for active locale (falling back to `description_en_md`).
    pub description_md: Option<String>,
    /// Rendered Markdown description for untagged `C` fallback.
    pub description_en_md: Option<String>,
    pub developer_name: Option<String>,
    pub developer_id: Option<String>,
    pub pkgnames: Vec<String>,
    pub bundle: Option<FlatpakBundle>,
    pub launchable_desktop_ids: Vec<String>,
    pub provides: ProvidesInfo,
    pub replaces: Vec<String>,
    pub extends: Vec<String>,
    pub urls: ComponentUrls,
    pub project_license: Option<String>,
    pub metadata_license: Option<String>,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub kudos: Vec<String>,
    pub tags: Vec<String>,
    pub icons: Vec<IconAsset>,
    pub screenshots: Vec<ScreenshotAsset>,
    pub releases: Vec<ReleaseInfo>,
    pub content_rating: Option<ContentRating>,
    pub branding_primary_color: Option<String>,
    pub custom: BTreeMap<String, String>,
}

impl AppStreamComponent {
    /// Canonical ID with `.desktop` suffix stripped.
    pub fn canonical_id(&self) -> &str {
        strip_desktop_suffix(&self.id)
    }

    /// First `<launchable type="desktop-id">` if present.
    pub fn desktop_id(&self) -> Option<&str> {
        self.launchable_desktop_ids.first().map(String::as_str)
    }

    /// Whether `flathub::verification::verified` is `"true"`.
    pub fn is_flathub_verified(&self) -> bool {
        self.custom
            .get("flathub::verification::verified")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    pub fn flathub_verification_method(&self) -> Option<&str> {
        self.custom
            .get("flathub::verification::method")
            .map(String::as_str)
    }

    pub fn flathub_verification_website(&self) -> Option<&str> {
        self.custom
            .get("flathub::verification::website")
            .map(String::as_str)
    }

    pub fn flathub_verification_login_name(&self) -> Option<&str> {
        self.custom
            .get("flathub::verification::login_name")
            .map(String::as_str)
    }

    pub fn flathub_verification_login_provider(&self) -> Option<&str> {
        self.custom
            .get("flathub::verification::login_provider")
            .map(String::as_str)
    }

    pub fn flathub_verification_login_is_org(&self) -> Option<bool> {
        self.custom
            .get("flathub::verification::login_is_organization")
            .map(|v| v.eq_ignore_ascii_case("true"))
    }

    pub fn flathub_verification_timestamp(&self) -> Option<i64> {
        self.custom
            .get("flathub::verification::timestamp")
            .and_then(|v| v.parse::<i64>().ok())
    }

    pub fn flathub_manifest(&self) -> Option<&str> {
        self.custom.get("flathub::manifest").map(String::as_str)
    }

    pub fn flathub_direct_upload(&self) -> bool {
        self.custom
            .get("flathub::direct_upload")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    pub fn flathub_build_log_url(&self) -> Option<&str> {
        self.custom
            .get("flathub::build::build_log_url")
            .map(String::as_str)
    }

    pub fn gnome_key_colors(&self) -> Option<&str> {
        self.custom
            .get("GnomeSoftware::key-colors")
            .map(String::as_str)
    }

    /// Whether marked as featured via `GnomeSoftware::FeatureTile` or `Featured` category.
    pub fn is_featured(&self) -> bool {
        self.custom
            .get("GnomeSoftware::FeatureTile")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            || self
                .categories
                .iter()
                .any(|c| c.eq_ignore_ascii_case("Featured"))
    }

    /// Whether marked popular via `GnomeSoftware::popular` kudo or custom key.
    pub fn is_popular(&self) -> bool {
        self.kudos.iter().any(|k| k == "GnomeSoftware::popular")
            || self
                .custom
                .get("GnomeSoftware::popular")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    /// Return Flatpak/AppStream tags from both `<tags>` and `X-Flatpak-Tags`.
    pub fn flatpak_tags(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        if let Some(raw) = self.custom.get("X-Flatpak-Tags") {
            for part in raw.split([';', ',']) {
                let t = part.trim();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Extract a `#rrggbb` accent hex color from `<branding>`, `GnomeSoftware::key-colors`,
    /// or `x-appcenter-color-primary`.
    pub fn accent_color_hex(&self) -> Option<String> {
        if let Some(hex) = &self.branding_primary_color {
            let trimmed = hex.trim();
            if trimmed.starts_with('#') && (trimmed.len() == 7 || trimmed.len() == 4) {
                return Some(trimmed.to_ascii_lowercase());
            }
        }
        if let Some(raw) = self.custom.get("x-appcenter-color-primary") {
            let trimmed = raw.trim();
            if trimmed.starts_with('#') && (trimmed.len() == 7 || trimmed.len() == 4) {
                return Some(trimmed.to_ascii_lowercase());
            }
        }
        if let Some(raw) = self.gnome_key_colors()
            && let Some(hex) = parse_first_rgb_tuple(raw)
        {
            return Some(hex);
        }
        None
    }

    /// Resolve the highest-resolution existing local/cached icon path across `icon_dirs`.
    pub fn resolve_best_icon_path(&self, icon_dirs: &[PathBuf]) -> Option<PathBuf> {
        for icon in &self.icons {
            if icon.kind == IconKind::Local {
                let p = PathBuf::from(&icon.value);
                if p.is_file() {
                    return Some(p);
                }
            }
        }

        // Prefer cached icons ordered by largest effective pixel size (width * scale).
        let mut cached: Vec<&IconAsset> = self
            .icons
            .iter()
            .filter(|i| i.kind == IconKind::Cached && !i.value.is_empty())
            .collect();
        cached.sort_by_key(|i| {
            let w = i.width.unwrap_or(64);
            let s = i.scale.unwrap_or(1);
            std::cmp::Reverse(w.saturating_mul(s))
        });

        for icon in cached {
            if icon.value.contains('/') || icon.value.contains("..") {
                continue;
            }
            for dir in icon_dirs {
                let candidate = dir.join(&icon.value);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Pick the highest-resolution remote icon URL if present.
    pub fn best_remote_icon_url(&self) -> Option<&str> {
        self.icons
            .iter()
            .filter(|i| i.kind == IconKind::Remote && !i.value.is_empty())
            .max_by_key(|i| i.width.unwrap_or(64).saturating_mul(i.scale.unwrap_or(1)))
            .map(|i| i.value.as_str())
    }
}

/// Deferred `<component merge="append|replace|remove">` entry collected in Pass 1.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeComponent {
    pub merge_kind: MergeKind,
    pub component: AppStreamComponent,
}

/// Summary of Pass 2 merge execution.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MergeStats {
    pub appended: usize,
    pub replaced: usize,
    pub removed: usize,
    pub unmatched: usize,
}

/// Result of parsing a single AppStream XML catalog file/stream.
#[derive(Debug, Default)]
pub struct ParsedCatalog {
    /// Informational `origin` attribute from `<components origin="...">` (NOT trusted for Flatpak).
    pub xml_origin: Option<String>,
    /// Informational `version` attribute from `<components version="...">`.
    pub xml_version: Option<String>,
    /// Parsed base components (without `merge="..."`).
    pub components: Vec<AppStreamComponent>,
    /// Collected merge components for Pass 2 application.
    pub merges: Vec<MergeComponent>,
    /// Count of malformed/hostile `<component>` elements skipped cleanly.
    pub skipped_malformed: usize,
}

impl ParsedCatalog {
    /// Apply any merge entries that appeared inside this same catalog file.
    pub fn apply_internal_merges(&mut self) -> MergeStats {
        if self.merges.is_empty() {
            return MergeStats::default();
        }
        apply_merges(&mut self.components, &self.merges)
    }
}

/// Pass 2: Apply collected merge overlays onto parsed base components by normalized ID
/// (`strip_desktop_suffix(id).to_ascii_lowercase()`). Never creates phantom apps for
/// unmatched merge IDs.
pub fn apply_merges(
    components: &mut Vec<AppStreamComponent>,
    merges: &[MergeComponent],
) -> MergeStats {
    let mut stats = MergeStats::default();
    if merges.is_empty() || components.is_empty() {
        stats.unmatched = merges.len();
        return stats;
    }

    let mut index: HashMap<String, Vec<usize>> = HashMap::with_capacity(components.len());
    for (idx, comp) in components.iter().enumerate() {
        let key = normalized_component_id(&comp.id);
        index.entry(key).or_default().push(idx);
    }

    let mut remove_flags = vec![false; components.len()];

    for merge in merges {
        let key = normalized_component_id(&merge.component.id);
        let Some(indices) = index.get(&key) else {
            stats.unmatched += 1;
            continue;
        };

        let mut matched_any = false;
        for &idx in indices {
            if remove_flags[idx] {
                continue;
            }
            matched_any = true;
            match merge.merge_kind {
                MergeKind::Append => {
                    merge_append_into(&mut components[idx], &merge.component);
                    stats.appended += 1;
                }
                MergeKind::Replace => {
                    merge_replace_into(&mut components[idx], &merge.component);
                    stats.replaced += 1;
                }
                MergeKind::Remove => {
                    remove_flags[idx] = true;
                    stats.removed += 1;
                }
            }
        }

        if !matched_any {
            stats.unmatched += 1;
        }
    }

    if stats.removed > 0 {
        let mut idx = 0;
        components.retain(|_| {
            let keep = !remove_flags[idx];
            idx += 1;
            keep
        });
    }

    stats
}

#[inline]
fn normalized_component_id(id: &str) -> String {
    strip_desktop_suffix(id.trim()).to_ascii_lowercase()
}

fn push_unique_str(dest: &mut Vec<String>, src: &[String]) {
    for item in src {
        if !item.is_empty() && !dest.contains(item) {
            dest.push(item.clone());
        }
    }
}

fn merge_append_into(target: &mut AppStreamComponent, overlay: &AppStreamComponent) {
    if target.name.is_empty() && !overlay.name.is_empty() {
        target.name = overlay.name.clone();
    }
    if target.name_en.is_empty() && !overlay.name_en.is_empty() {
        target.name_en = overlay.name_en.clone();
    }
    if target.summary.is_empty() && !overlay.summary.is_empty() {
        target.summary = overlay.summary.clone();
    }
    if target.summary_en.is_empty() && !overlay.summary_en.is_empty() {
        target.summary_en = overlay.summary_en.clone();
    }
    if target.description_md.is_none() {
        target.description_md = overlay.description_md.clone();
    }
    if target.description_en_md.is_none() {
        target.description_en_md = overlay.description_en_md.clone();
    }
    if target.developer_name.is_none() {
        target.developer_name = overlay.developer_name.clone();
    }
    if target.developer_id.is_none() {
        target.developer_id = overlay.developer_id.clone();
    }
    if target.project_license.is_none() {
        target.project_license = overlay.project_license.clone();
    }
    if target.metadata_license.is_none() {
        target.metadata_license = overlay.metadata_license.clone();
    }
    if target.bundle.is_none() {
        target.bundle = overlay.bundle.clone();
    }
    if target.content_rating.is_none() {
        target.content_rating = overlay.content_rating.clone();
    }
    if target.branding_primary_color.is_none() {
        target.branding_primary_color = overlay.branding_primary_color.clone();
    }

    push_unique_str(&mut target.pkgnames, &overlay.pkgnames);
    push_unique_str(
        &mut target.launchable_desktop_ids,
        &overlay.launchable_desktop_ids,
    );
    push_unique_str(&mut target.provides.binaries, &overlay.provides.binaries);
    push_unique_str(&mut target.provides.ids, &overlay.provides.ids);
    push_unique_str(
        &mut target.provides.mediatypes,
        &overlay.provides.mediatypes,
    );
    push_unique_str(&mut target.provides.libraries, &overlay.provides.libraries);
    push_unique_str(
        &mut target.provides.dbus_services,
        &overlay.provides.dbus_services,
    );
    push_unique_str(&mut target.replaces, &overlay.replaces);
    push_unique_str(&mut target.extends, &overlay.extends);
    push_unique_str(&mut target.categories, &overlay.categories);
    push_unique_str(&mut target.keywords, &overlay.keywords);
    push_unique_str(&mut target.kudos, &overlay.kudos);
    push_unique_str(&mut target.tags, &overlay.tags);

    if target.urls.homepage.is_none() {
        target.urls.homepage = overlay.urls.homepage.clone();
    }
    if target.urls.bugtracker.is_none() {
        target.urls.bugtracker = overlay.urls.bugtracker.clone();
    }
    if target.urls.vcs_browser.is_none() {
        target.urls.vcs_browser = overlay.urls.vcs_browser.clone();
    }
    if target.urls.donation.is_none() {
        target.urls.donation = overlay.urls.donation.clone();
    }
    if target.urls.help.is_none() {
        target.urls.help = overlay.urls.help.clone();
    }
    if target.urls.translate.is_none() {
        target.urls.translate = overlay.urls.translate.clone();
    }
    if target.urls.contribute.is_none() {
        target.urls.contribute = overlay.urls.contribute.clone();
    }
    if target.urls.contact.is_none() {
        target.urls.contact = overlay.urls.contact.clone();
    }
    if target.urls.faq.is_none() {
        target.urls.faq = overlay.urls.faq.clone();
    }

    for icon in &overlay.icons {
        if !target.icons.contains(icon) {
            target.icons.push(icon.clone());
        }
    }
    for shot in &overlay.screenshots {
        if !target
            .screenshots
            .iter()
            .any(|s| s.source_url == shot.source_url)
        {
            target.screenshots.push(shot.clone());
        }
    }
    for rel in &overlay.releases {
        if !target.releases.iter().any(|r| r.version == rel.version) {
            target.releases.push(rel.clone());
        }
    }
    for (k, v) in &overlay.custom {
        target.custom.insert(k.clone(), v.clone());
    }
}

fn merge_replace_into(target: &mut AppStreamComponent, overlay: &AppStreamComponent) {
    if overlay.raw_type.is_some() {
        target.kind = overlay.kind;
        target.raw_type = overlay.raw_type.clone();
    }
    if !overlay.name.is_empty() {
        target.name = overlay.name.clone();
    }
    if !overlay.name_en.is_empty() {
        target.name_en = overlay.name_en.clone();
    }
    if !overlay.summary.is_empty() {
        target.summary = overlay.summary.clone();
    }
    if !overlay.summary_en.is_empty() {
        target.summary_en = overlay.summary_en.clone();
    }
    if overlay.description_md.is_some() {
        target.description_md = overlay.description_md.clone();
    }
    if overlay.description_en_md.is_some() {
        target.description_en_md = overlay.description_en_md.clone();
    }
    if overlay.developer_name.is_some() {
        target.developer_name = overlay.developer_name.clone();
    }
    if overlay.developer_id.is_some() {
        target.developer_id = overlay.developer_id.clone();
    }
    if !overlay.pkgnames.is_empty() {
        target.pkgnames = overlay.pkgnames.clone();
    }
    if overlay.bundle.is_some() {
        target.bundle = overlay.bundle.clone();
    }
    if !overlay.launchable_desktop_ids.is_empty() {
        target.launchable_desktop_ids = overlay.launchable_desktop_ids.clone();
    }
    if !overlay.provides.binaries.is_empty() {
        target.provides.binaries = overlay.provides.binaries.clone();
    }
    if !overlay.provides.ids.is_empty() {
        target.provides.ids = overlay.provides.ids.clone();
    }
    if !overlay.provides.mediatypes.is_empty() {
        target.provides.mediatypes = overlay.provides.mediatypes.clone();
    }
    if !overlay.provides.libraries.is_empty() {
        target.provides.libraries = overlay.provides.libraries.clone();
    }
    if !overlay.provides.dbus_services.is_empty() {
        target.provides.dbus_services = overlay.provides.dbus_services.clone();
    }
    if !overlay.replaces.is_empty() {
        target.replaces = overlay.replaces.clone();
    }
    if !overlay.extends.is_empty() {
        target.extends = overlay.extends.clone();
    }
    if overlay.urls.homepage.is_some() {
        target.urls.homepage = overlay.urls.homepage.clone();
    }
    if overlay.urls.bugtracker.is_some() {
        target.urls.bugtracker = overlay.urls.bugtracker.clone();
    }
    if overlay.urls.vcs_browser.is_some() {
        target.urls.vcs_browser = overlay.urls.vcs_browser.clone();
    }
    if overlay.urls.donation.is_some() {
        target.urls.donation = overlay.urls.donation.clone();
    }
    if overlay.urls.help.is_some() {
        target.urls.help = overlay.urls.help.clone();
    }
    if overlay.urls.translate.is_some() {
        target.urls.translate = overlay.urls.translate.clone();
    }
    if overlay.urls.contribute.is_some() {
        target.urls.contribute = overlay.urls.contribute.clone();
    }
    if overlay.urls.contact.is_some() {
        target.urls.contact = overlay.urls.contact.clone();
    }
    if overlay.urls.faq.is_some() {
        target.urls.faq = overlay.urls.faq.clone();
    }
    if overlay.project_license.is_some() {
        target.project_license = overlay.project_license.clone();
    }
    if overlay.metadata_license.is_some() {
        target.metadata_license = overlay.metadata_license.clone();
    }
    if !overlay.categories.is_empty() {
        target.categories = overlay.categories.clone();
    }
    if !overlay.keywords.is_empty() {
        target.keywords = overlay.keywords.clone();
    }
    if !overlay.kudos.is_empty() {
        target.kudos = overlay.kudos.clone();
    }
    if !overlay.tags.is_empty() {
        target.tags = overlay.tags.clone();
    }
    if !overlay.icons.is_empty() {
        target.icons = overlay.icons.clone();
    }
    if !overlay.screenshots.is_empty() {
        target.screenshots = overlay.screenshots.clone();
    }
    if !overlay.releases.is_empty() {
        target.releases = overlay.releases.clone();
    }
    if overlay.content_rating.is_some() {
        target.content_rating = overlay.content_rating.clone();
    }
    if overlay.branding_primary_color.is_some() {
        target.branding_primary_color = overlay.branding_primary_color.clone();
    }
    if !overlay.custom.is_empty() {
        for (k, v) in &overlay.custom {
            target.custom.insert(k.clone(), v.clone());
        }
    }
}

/// Parse an AppStream catalog file from disk, auto-detecting `.xml`, `.xml.gz`, and `.xml.zst`
/// via extension and magic-byte sniffing.
pub fn parse_catalog_file(
    path: &Path,
    options: &ParseOptions,
) -> Result<ParsedCatalog, AppStreamError> {
    let file = File::open(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buffered = BufReader::with_capacity(64 * 1024, file);
    let compression = detect_compression(path, &mut buffered)?;

    match compression {
        Compression::Plain => parse_catalog_reader(buffered, options),
        Compression::Gzip => {
            let decoder = MultiGzDecoder::new(buffered);
            parse_catalog_reader(BufReader::with_capacity(64 * 1024, decoder), options)
        }
        Compression::Zstd => {
            let decoder = zstd::stream::read::Decoder::new(buffered).map_err(|source| {
                AppStreamError::IoPath {
                    path: path.to_path_buf(),
                    source,
                }
            })?;
            parse_catalog_reader(BufReader::with_capacity(64 * 1024, decoder), options)
        }
    }
}

/// Parse an AppStream catalog directly from an in-memory XML string.
pub fn parse_catalog_str(
    xml: &str,
    options: &ParseOptions,
) -> Result<ParsedCatalog, AppStreamError> {
    parse_catalog_reader(Cursor::new(xml.as_bytes()), options)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compression {
    Plain,
    Gzip,
    Zstd,
}

fn detect_compression<R: BufRead>(
    path: &Path,
    reader: &mut R,
) -> Result<Compression, AppStreamError> {
    let buf = reader.fill_buf()?;
    if buf.len() >= 2 && buf[0] == 0x1f && buf[1] == 0x8b {
        return Ok(Compression::Gzip);
    }
    if buf.len() >= 4 && buf[0] == 0x28 && buf[1] == 0xb5 && buf[2] == 0x2f && buf[3] == 0xfd {
        return Ok(Compression::Zstd);
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".gz") {
        Ok(Compression::Gzip)
    } else if name.ends_with(".zst") {
        Ok(Compression::Zstd)
    } else {
        Ok(Compression::Plain)
    }
}

/// Zero-allocation stack of active XML tag names used for depth enforcement & end-tag validation.
struct TagStack {
    names: [[u8; 32]; MAX_NESTING_DEPTH],
    lens: [u16; MAX_NESTING_DEPTH],
    depth: usize,
}

impl TagStack {
    fn new() -> Self {
        Self {
            names: [[0u8; 32]; MAX_NESTING_DEPTH],
            lens: [0u16; MAX_NESTING_DEPTH],
            depth: 0,
        }
    }

    #[inline]
    fn push(&mut self, tag: &[u8]) -> Result<(), ComponentAbort> {
        if self.depth >= MAX_NESTING_DEPTH {
            return Err(ComponentAbort::MaxDepthExceeded);
        }
        let copy_len = tag.len().min(32);
        self.names[self.depth][..copy_len].copy_from_slice(&tag[..copy_len]);
        self.lens[self.depth] = tag.len().min(u16::MAX as usize) as u16;
        self.depth += 1;
        Ok(())
    }

    #[inline]
    fn pop_matches(&mut self, end_tag: &[u8]) -> bool {
        if self.depth == 0 {
            return false;
        }
        let idx = self.depth - 1;
        let expected_len = self.lens[idx] as usize;
        let copy_len = end_tag.len().min(32);
        let matches =
            expected_len == end_tag.len() && self.names[idx][..copy_len] == end_tag[..copy_len];
        if matches {
            self.depth -= 1;
        }
        matches
    }

    #[inline]
    fn depth(&self) -> usize {
        self.depth
    }

    #[inline]
    fn reset_to(&mut self, depth: usize) {
        self.depth = depth.min(MAX_NESTING_DEPTH);
    }
}

/// Explicit untagged-`C` vs. localized-`xml:lang` value holder.
#[derive(Debug, Default)]
struct LocalizedSlot {
    c_value: Option<String>,
    best_value: Option<String>,
    best_rank: usize,
}

impl LocalizedSlot {
    fn new() -> Self {
        Self {
            c_value: None,
            best_value: None,
            best_rank: usize::MAX,
        }
    }

    fn insert(&mut self, is_untagged: bool, rank: usize, value: String) {
        if value.is_empty() {
            return;
        }
        if is_untagged && self.c_value.is_none() {
            self.c_value = Some(value.clone());
        }
        if rank < self.best_rank {
            self.best_rank = rank;
            self.best_value = Some(value);
        }
    }

    fn into_pair(self) -> (Option<String>, Option<String>) {
        let loc = self.best_value.or_else(|| self.c_value.clone());
        let en = self.c_value.or_else(|| loc.clone());
        (loc, en)
    }
}

#[derive(Debug)]
enum ComponentAbort {
    MaxDepthExceeded,
    MaxTextExceeded,
    Malformed(&'static str),
    XmlError(String),
    Io(std::io::Error),
    AlreadyClosedComponent,
}

impl std::fmt::Display for ComponentAbort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MaxDepthExceeded => {
                write!(f, "max XML nesting depth ({MAX_NESTING_DEPTH}) exceeded")
            }
            Self::MaxTextExceeded => write!(
                f,
                "max XML text node size ({MAX_TEXT_NODE_BYTES} bytes) exceeded"
            ),
            Self::Malformed(msg) => write!(f, "malformed component XML: {msg}"),
            Self::XmlError(msg) => write!(f, "XML decode error: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::AlreadyClosedComponent => write!(f, "premature </component> close"),
        }
    }
}

/// Stream-parse an AppStream XML catalog from any [`BufRead`] source using a single reusable buffer.
pub fn parse_catalog_reader<R: BufRead>(
    reader_src: R,
    options: &ParseOptions,
) -> Result<ParsedCatalog, AppStreamError> {
    let mut reader = Reader::from_reader(reader_src);
    reader.config_mut().trim_text(false);
    reader.config_mut().allow_dangling_amp = true;
    reader.config_mut().check_end_names = false;
    reader.config_mut().expand_empty_elements = false;

    let mut catalog = ParsedCatalog::default();
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut skip_buf = Vec::with_capacity(4 * 1024);
    let mut tag_stack = TagStack::new();

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = e.name();
                let tag_bytes = name.as_ref();
                if tag_bytes == b"components" {
                    if let Err(ComponentAbort::MaxDepthExceeded) = tag_stack.push(tag_bytes) {
                        return Err(AppStreamError::Xml("root nesting depth exceeded".into()));
                    }
                    for attr in e.attributes().flatten() {
                        if let Ok(val) = attr.unescape_value() {
                            match attr.key.as_ref() {
                                b"origin" => catalog.xml_origin = Some(val.into_owned()),
                                b"version" => catalog.xml_version = Some(val.into_owned()),
                                _ => {}
                            }
                        }
                    }
                } else if tag_bytes == b"component" {
                    let base_depth = tag_stack.depth();
                    let raw_type = attr_value(&e, b"type");
                    let merge_attr = attr_value(&e, b"merge");
                    let merge_kind = merge_attr.as_deref().and_then(MergeKind::parse);

                    if let Err(err) = tag_stack.push(tag_bytes) {
                        warn!(origin = %options.origin, ?err, "skipping component exceeding max nesting depth");
                        catalog.skipped_malformed += 1;
                        drain_to_component_end(&mut reader, &mut skip_buf, 1)?;
                        tag_stack.reset_to(base_depth);
                        continue;
                    }

                    match parse_component(
                        &mut reader,
                        &mut buf,
                        &mut skip_buf,
                        &mut tag_stack,
                        base_depth,
                        raw_type,
                        merge_kind.is_some(),
                        options,
                    ) {
                        Ok(Some(comp)) => {
                            if let Some(mk) = merge_kind {
                                catalog.merges.push(MergeComponent {
                                    merge_kind: mk,
                                    component: comp,
                                });
                            } else {
                                catalog.components.push(comp);
                            }
                        }
                        Ok(None) => {
                            catalog.skipped_malformed += 1;
                        }
                        Err(ComponentAbort::Io(io_err)) => return Err(AppStreamError::Io(io_err)),
                        Err(ComponentAbort::AlreadyClosedComponent) => {
                            warn!(
                                origin = %options.origin,
                                "skipped malformed <component> (premature </component>)"
                            );
                            catalog.skipped_malformed += 1;
                            tag_stack.reset_to(base_depth);
                        }
                        Err(abort) => {
                            warn!(
                                origin = %options.origin,
                                reason = %abort,
                                "skipped malformed or hostile <component>"
                            );
                            catalog.skipped_malformed += 1;
                            let current_rel = tag_stack.depth().saturating_sub(base_depth).max(1);
                            drain_to_component_end(&mut reader, &mut skip_buf, current_rel)?;
                            tag_stack.reset_to(base_depth);
                        }
                    }
                } else {
                    // Other top-level tag outside <component>; track depth up to cap
                    if tag_stack.push(tag_bytes).is_err() {
                        warn!(origin = %options.origin, "skipping overly nested non-component element");
                        let end = tag_bytes.to_vec();
                        let _ =
                            reader.read_to_end_into(quick_xml::name::QName(&end), &mut skip_buf);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let _ = tag_stack.pop_matches(e.name().as_ref());
            }
            Ok(Event::DocType(_)) => {
                // Deliberately ignore DTD declarations (zero entity expansion / billion-laughs immunity).
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(quick_xml::Error::Io(io_err)) => {
                return Err(AppStreamError::Io(std::io::Error::new(
                    io_err.kind(),
                    io_err.to_string(),
                )));
            }
            Err(err) => {
                warn!(origin = %options.origin, error = %err, "malformed XML event at catalog top-level; stopping stream");
                catalog.skipped_malformed += 1;
                break;
            }
        }
    }

    Ok(catalog)
}

fn drain_to_component_end<R: BufRead>(
    reader: &mut Reader<R>,
    skip_buf: &mut Vec<u8>,
    mut rel_depth: usize,
) -> Result<(), AppStreamError> {
    let mut comp_nesting: usize = 1;
    loop {
        skip_buf.clear();
        match reader.read_event_into(skip_buf) {
            Ok(Event::Start(e)) => {
                rel_depth = rel_depth.saturating_add(1);
                if e.name().as_ref() == b"component" {
                    comp_nesting = comp_nesting.saturating_add(1);
                }
            }
            Ok(Event::End(e)) => {
                rel_depth = rel_depth.saturating_sub(1);
                if e.name().as_ref() == b"component" {
                    comp_nesting = comp_nesting.saturating_sub(1);
                    if comp_nesting == 0 {
                        return Ok(());
                    }
                }
                if rel_depth == 0 {
                    return Ok(());
                }
            }
            Ok(Event::Eof) => return Ok(()),
            Ok(_) => {}
            Err(quick_xml::Error::Io(io_err)) => {
                return Err(AppStreamError::Io(std::io::Error::new(
                    io_err.kind(),
                    io_err.to_string(),
                )));
            }
            Err(_) => {
                // Malformed syntax inside the already-poisoned component; keep scanning for </component> or EOF.
                return Ok(());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_component<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    base_depth: usize,
    raw_type: Option<String>,
    is_merge: bool,
    options: &ParseOptions,
) -> Result<Option<AppStreamComponent>, ComponentAbort> {
    let mut id = String::new();
    let mut name_slot = LocalizedSlot::new();
    let mut summary_slot = LocalizedSlot::new();
    let mut desc_slot = LocalizedSlot::new();
    let mut dev_name_slot = LocalizedSlot::new();
    let mut developer_id: Option<String> = None;
    let mut pkgnames: Vec<String> = Vec::new();
    let mut bundle: Option<FlatpakBundle> = None;
    let mut launchable_desktop_ids: Vec<String> = Vec::new();
    let mut provides = ProvidesInfo::default();
    let mut replaces: Vec<String> = Vec::new();
    let mut extends: Vec<String> = Vec::new();
    let mut urls = ComponentUrls::default();
    let mut project_license: Option<String> = None;
    let mut metadata_license: Option<String> = None;
    let mut categories: Vec<String> = Vec::new();
    let mut keywords: Vec<String> = Vec::new();
    let mut kudos: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut icons: Vec<IconAsset> = Vec::new();
    let mut screenshots: Vec<ScreenshotAsset> = Vec::new();
    let mut releases: Vec<ReleaseInfo> = Vec::new();
    let mut content_rating: Option<ContentRating> = None;
    let mut branding_primary_color: Option<String> = None;
    let mut custom: BTreeMap<String, String> = BTreeMap::new();

    let comp_depth = base_depth + 1;

    loop {
        buf.clear();
        let event = read_event_checked(reader, buf)?;
        match event {
            Event::Start(e) => {
                let tag_name = TagBuf::from_slice(e.name().as_ref());
                tag_stack.push(tag_name.as_slice())?;

                match tag_name.as_slice() {
                    b"id" => {
                        let txt = read_simple_text(reader, buf, tag_stack, b"id")?;
                        if !txt.is_empty() {
                            id = txt;
                        }
                    }
                    b"name" => {
                        let lang = attr_lang_match(&e, &options.locale);
                        read_localized_leaf(
                            lang,
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"name",
                            &mut name_slot,
                        )?;
                    }
                    b"summary" => {
                        let lang = attr_lang_match(&e, &options.locale);
                        read_localized_leaf(
                            lang,
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"summary",
                            &mut summary_slot,
                        )?;
                    }
                    b"developer_name" => {
                        let lang = attr_lang_match(&e, &options.locale);
                        read_localized_leaf(
                            lang,
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"developer_name",
                            &mut dev_name_slot,
                        )?;
                    }
                    b"developer" => {
                        if let Some(did) = attr_value(&e, b"id")
                            && !did.is_empty()
                        {
                            developer_id = Some(did);
                        }
                        parse_developer(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &options.locale,
                            &mut dev_name_slot,
                        )?;
                    }
                    b"description" => {
                        let lang = attr_lang_match(&e, &options.locale);
                        parse_description(
                            lang,
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &options.locale,
                            &mut desc_slot,
                        )?;
                    }
                    b"pkgname" => {
                        let pkg = read_simple_text(reader, buf, tag_stack, b"pkgname")?;
                        if !pkg.is_empty() && !pkgnames.contains(&pkg) {
                            pkgnames.push(pkg);
                        }
                    }
                    b"bundle" => {
                        let btype = attr_value(&e, b"type");
                        let runtime = attr_value(&e, b"runtime");
                        let sdk = attr_value(&e, b"sdk");
                        let val = read_simple_text(reader, buf, tag_stack, b"bundle")?;
                        if btype.as_deref() == Some("flatpak") && !val.is_empty() {
                            bundle = Some(FlatpakBundle {
                                ref_string: val,
                                runtime,
                                sdk,
                            });
                        }
                    }
                    b"launchable" => {
                        let ltype = attr_value(&e, b"type");
                        let val = read_simple_text(reader, buf, tag_stack, b"launchable")?;
                        if ltype.as_deref() == Some("desktop-id")
                            && !val.is_empty()
                            && !launchable_desktop_ids.contains(&val)
                        {
                            launchable_desktop_ids.push(val);
                        }
                    }
                    b"provides" => {
                        parse_provides(reader, buf, skip_buf, tag_stack, &mut provides)?;
                    }
                    b"replaces" => {
                        parse_id_list(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"replaces",
                            &mut replaces,
                        )?;
                    }
                    b"extends" => {
                        let val = read_simple_text(reader, buf, tag_stack, b"extends")?;
                        if !val.is_empty() && !extends.contains(&val) {
                            extends.push(val);
                        }
                    }
                    b"url" => {
                        let utype = attr_value(&e, b"type").unwrap_or_default();
                        let val = read_simple_text(reader, buf, tag_stack, b"url")?;
                        if !val.is_empty() {
                            match utype.as_str() {
                                "homepage" => urls.homepage = Some(val),
                                "bugtracker" => urls.bugtracker = Some(val),
                                "vcs-browser" => urls.vcs_browser = Some(val),
                                "donation" => urls.donation = Some(val),
                                "help" => urls.help = Some(val),
                                "translate" => urls.translate = Some(val),
                                "contribute" => urls.contribute = Some(val),
                                "contact" => urls.contact = Some(val),
                                "faq" => urls.faq = Some(val),
                                _ => {}
                            }
                        }
                    }
                    b"project_license" => {
                        let val = read_simple_text(reader, buf, tag_stack, b"project_license")?;
                        if !val.is_empty() {
                            project_license = Some(val);
                        }
                    }
                    b"metadata_license" => {
                        let val = read_simple_text(reader, buf, tag_stack, b"metadata_license")?;
                        if !val.is_empty() {
                            metadata_license = Some(val);
                        }
                    }
                    b"categories" => {
                        parse_simple_list(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"categories",
                            b"category",
                            &mut categories,
                        )?;
                    }
                    b"keywords" => {
                        parse_keywords(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &options.locale,
                            &mut keywords,
                        )?;
                    }
                    b"kudos" => {
                        parse_simple_list(
                            reader, buf, skip_buf, tag_stack, b"kudos", b"kudo", &mut kudos,
                        )?;
                    }
                    b"tags" => {
                        parse_simple_list(
                            reader, buf, skip_buf, tag_stack, b"tags", b"tag", &mut tags,
                        )?;
                    }
                    b"icon" => {
                        let kind_attr = attr_value(&e, b"type");
                        let width = attr_u32(&e, b"width");
                        let height = attr_u32(&e, b"height");
                        let scale = attr_u32(&e, b"scale");
                        let val = read_simple_text(reader, buf, tag_stack, b"icon")?;
                        if let Some(kind) = kind_attr.as_deref().and_then(IconKind::parse)
                            && !val.is_empty()
                        {
                            icons.push(IconAsset {
                                kind,
                                value: val,
                                width,
                                height,
                                scale,
                            });
                        }
                    }
                    b"screenshots" => {
                        parse_screenshots(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &options.locale,
                            &mut screenshots,
                        )?;
                    }
                    b"releases" => {
                        parse_releases(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &options.locale,
                            &mut releases,
                        )?;
                    }
                    b"content_rating" => {
                        let rtype =
                            attr_value(&e, b"type").unwrap_or_else(|| "oars-1.1".to_string());
                        let cr = parse_content_rating(reader, buf, skip_buf, tag_stack, rtype)?;
                        content_rating = Some(cr);
                    }
                    b"branding" => {
                        parse_branding(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            &mut branding_primary_color,
                        )?;
                    }
                    b"custom" => {
                        parse_custom(reader, buf, skip_buf, tag_stack, &mut custom)?;
                    }
                    _ => {
                        // Skip unrecognized child elements safely while enforcing depth/text caps.
                        skip_checked_element(reader, buf, tag_stack, tag_name.as_slice())?;
                    }
                }
            }
            Event::Empty(e) => {
                if e.name().as_ref() == b"content_rating" {
                    let rtype = attr_value(&e, b"type").unwrap_or_else(|| "oars-1.1".to_string());
                    content_rating = Some(ContentRating {
                        rating_type: rtype,
                        attributes: BTreeMap::new(),
                    });
                }
            }
            Event::End(e) => {
                if e.name().as_ref() == b"component" && tag_stack.depth() == comp_depth {
                    let _ = tag_stack.pop_matches(b"component");
                    break;
                }
                return Err(ComponentAbort::Malformed(
                    "unexpected end tag in <component>",
                ));
            }
            Event::Text(t) => {
                if t.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::CData(c) => {
                if c.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::Eof => {
                return Err(ComponentAbort::Malformed(
                    "unexpected EOF inside <component>",
                ));
            }
            _ => {}
        }
    }

    if id.is_empty() {
        warn!(origin = %options.origin, "skipping AppStream <component> with missing <id>");
        return Ok(None);
    }

    let (name_loc, name_en_opt) = name_slot.into_pair();
    let (sum_loc, sum_en_opt) = summary_slot.into_pair();
    let (desc_loc, desc_en) = desc_slot.into_pair();
    let (dev_loc, _) = dev_name_slot.into_pair();

    let kind = map_component_kind(raw_type.as_deref(), is_merge);

    // Promote X-Flatpak-Tags entries into tags if present
    if let Some(raw_tags) = custom.get("X-Flatpak-Tags") {
        for part in raw_tags.split([';', ',']) {
            let t = part.trim();
            if !t.is_empty() && !tags.iter().any(|existing| existing == t) {
                tags.push(t.to_string());
            }
        }
    }

    Ok(Some(AppStreamComponent {
        id,
        kind,
        raw_type,
        origin: options.origin.clone(),
        source_kind: options.source_kind,
        scope: options.scope,
        name: name_loc.unwrap_or_default(),
        name_en: name_en_opt.unwrap_or_default(),
        summary: sum_loc.unwrap_or_default(),
        summary_en: sum_en_opt.unwrap_or_default(),
        description_md: desc_loc,
        description_en_md: desc_en,
        developer_name: dev_loc,
        developer_id,
        pkgnames,
        bundle,
        launchable_desktop_ids,
        provides,
        replaces,
        extends,
        urls,
        project_license,
        metadata_license,
        categories,
        keywords,
        kudos,
        tags,
        icons,
        screenshots,
        releases,
        content_rating,
        branding_primary_color,
        custom,
    }))
}

fn map_component_kind(raw_type: Option<&str>, is_merge: bool) -> AppKind {
    match raw_type.map(str::trim) {
        Some("desktop" | "desktop-application" | "webapp" | "web-application") => AppKind::Desktop,
        Some("console-application" | "console") => AppKind::Console,
        Some("addon" | "codec" | "driver" | "localization") => AppKind::Addon,
        Some("font") => AppKind::Font,
        Some("inputmethod" | "input-method") => AppKind::Inputmethod,
        Some("shell-extension" | "shell_extension") => AppKind::ShellExtension,
        Some("runtime" | "operating-system") => AppKind::Runtime,
        Some("generic" | "repository" | "firmware") => AppKind::Library,
        None if is_merge => AppKind::Desktop,
        _ => AppKind::Library,
    }
}

fn read_localized_leaf<R: BufRead>(
    lang: LangMatch,
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    tag_name: &[u8],
    slot: &mut LocalizedSlot,
) -> Result<(), ComponentAbort> {
    let (is_untagged, rank) = match lang {
        LangMatch::Untagged(r) => (true, r),
        LangMatch::Matched(r) => (false, r),
        LangMatch::Skip => {
            // Zero-allocation skip of non-matching locale using read_to_end_into()
            skip_via_read_to_end(reader, skip_buf, tag_stack, tag_name)?;
            return Ok(());
        }
    };
    let text = read_simple_text(reader, buf, tag_stack, tag_name)?;
    slot.insert(is_untagged, rank, text);
    Ok(())
}

fn parse_developer<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
    slot: &mut LocalizedSlot,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = TagBuf::from_slice(e.name().as_ref());
                tag_stack.push(name.as_slice())?;
                if name.as_slice() == b"name" {
                    let lang = attr_lang_match(&e, locale);
                    read_localized_leaf(lang, reader, buf, skip_buf, tag_stack, b"name", slot)?;
                } else {
                    skip_checked_element(reader, buf, tag_stack, name.as_slice())?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"developer");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <developer>")),
            _ => {}
        }
    }
}

fn parse_provides<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    provides: &mut ProvidesInfo,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                match name.as_slice() {
                    b"binary" => {
                        let v = read_simple_text(reader, buf, tag_stack, b"binary")?;
                        if !v.is_empty() && !provides.binaries.contains(&v) {
                            provides.binaries.push(v);
                        }
                    }
                    b"id" => {
                        let v = read_simple_text(reader, buf, tag_stack, b"id")?;
                        if !v.is_empty() && !provides.ids.contains(&v) {
                            provides.ids.push(v);
                        }
                    }
                    b"mediatype" => {
                        let v = read_simple_text(reader, buf, tag_stack, b"mediatype")?;
                        if !v.is_empty() && !provides.mediatypes.contains(&v) {
                            provides.mediatypes.push(v);
                        }
                    }
                    b"library" => {
                        let v = read_simple_text(reader, buf, tag_stack, b"library")?;
                        if !v.is_empty() && !provides.libraries.contains(&v) {
                            provides.libraries.push(v);
                        }
                    }
                    b"dbus" => {
                        let v = read_simple_text(reader, buf, tag_stack, b"dbus")?;
                        if !v.is_empty() && !provides.dbus_services.contains(&v) {
                            provides.dbus_services.push(v);
                        }
                    }
                    _ => {
                        skip_checked_element(reader, buf, tag_stack, &name)?;
                    }
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"provides");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <provides>")),
            _ => {}
        }
    }
}

fn parse_id_list<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    parent_tag: &[u8],
    out: &mut Vec<String>,
) -> Result<(), ComponentAbort> {
    parse_simple_list(reader, buf, _skip_buf, tag_stack, parent_tag, b"id", out)
}

fn parse_simple_list<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    parent_tag: &[u8],
    item_tag: &[u8],
    out: &mut Vec<String>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == item_tag {
                    let v = read_simple_text(reader, buf, tag_stack, item_tag)?;
                    if !v.is_empty() && !out.contains(&v) {
                        out.push(v);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), parent_tag);
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in list element")),
            _ => {}
        }
    }
}

fn parse_keywords<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
    out: &mut Vec<String>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = TagBuf::from_slice(e.name().as_ref());
                tag_stack.push(name.as_slice())?;
                if name.as_slice() == b"keyword" {
                    if attr_lang_match(&e, locale) == LangMatch::Skip {
                        skip_via_read_to_end(reader, skip_buf, tag_stack, b"keyword")?;
                        continue;
                    }
                    let v = read_simple_text(reader, buf, tag_stack, b"keyword")?;
                    if !v.is_empty() && !out.iter().any(|k| k.eq_ignore_ascii_case(&v)) {
                        out.push(v);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, name.as_slice())?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"keywords");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <keywords>")),
            _ => {}
        }
    }
}

fn parse_screenshots<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
    out: &mut Vec<ScreenshotAsset>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == b"screenshot" {
                    if let Some(shot) =
                        parse_single_screenshot(reader, buf, skip_buf, tag_stack, locale)?
                    {
                        out.push(shot);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"screenshots");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <screenshots>")),
            _ => {}
        }
    }
}

fn parse_single_screenshot<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
) -> Result<Option<ScreenshotAsset>, ComponentAbort> {
    let mut source_url: Option<String> = None;
    let mut source_width: Option<u32> = None;
    let mut source_height: Option<u32> = None;
    let mut best_thumb: Option<(u32, String)> = None;
    let mut caption_slot = LocalizedSlot::new();

    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                match name.as_slice() {
                    b"image" => {
                        let itype = attr_value(&e, b"type").unwrap_or_else(|| "source".to_string());
                        let w = attr_u32(&e, b"width");
                        let h = attr_u32(&e, b"height");
                        let url = read_simple_text(reader, buf, tag_stack, b"image")?;
                        if !url.is_empty() {
                            if itype == "thumbnail" {
                                let width_val = w.unwrap_or(0);
                                let should_replace = match &best_thumb {
                                    None => true,
                                    Some((prev_w, _)) => {
                                        // Prefer medium-high HiDPI thumbnails (~752px) over tiny ones
                                        let prev_dist = prev_w.abs_diff(752);
                                        let new_dist = width_val.abs_diff(752);
                                        new_dist < prev_dist
                                    }
                                };
                                if should_replace {
                                    best_thumb = Some((width_val, url));
                                }
                            } else if source_url.is_none() {
                                source_url = Some(url);
                                source_width = w;
                                source_height = h;
                            }
                        }
                    }
                    b"caption" => {
                        let lang = attr_lang_match(&e, locale);
                        read_localized_leaf(
                            lang,
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"caption",
                            &mut caption_slot,
                        )?;
                    }
                    _ => {
                        skip_checked_element(reader, buf, tag_stack, &name)?;
                    }
                }
            }
            Event::End(e) => {
                finish_end_tag(tag_stack, e.name().as_ref(), b"screenshot")?;
                break;
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <screenshot>")),
            _ => {}
        }
    }

    let thumb_url = best_thumb.map(|(_, u)| u);
    let Some(final_source) = source_url.or_else(|| thumb_url.clone()) else {
        return Ok(None);
    };
    let (caption, _) = caption_slot.into_pair();

    Ok(Some(ScreenshotAsset {
        thumb_url,
        source_url: final_source,
        width: source_width,
        height: source_height,
        caption,
    }))
}

fn parse_releases<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
    out: &mut Vec<ReleaseInfo>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == b"release" {
                    let version = attr_value(&e, b"version").unwrap_or_default();
                    let timestamp = attr_i64(&e, b"timestamp");
                    let date = attr_value(&e, b"date");
                    let mut url: Option<String> = None;
                    let mut desc_slot = LocalizedSlot::new();

                    loop {
                        buf.clear();
                        match read_event_checked(reader, buf)? {
                            Event::Start(re) => {
                                let rname = re.name().as_ref().to_vec();
                                tag_stack.push(&rname)?;
                                match rname.as_slice() {
                                    b"description" => {
                                        let lang = attr_lang_match(&re, locale);
                                        parse_description(
                                            lang,
                                            reader,
                                            buf,
                                            skip_buf,
                                            tag_stack,
                                            locale,
                                            &mut desc_slot,
                                        )?;
                                    }
                                    b"url" => {
                                        let u = read_simple_text(reader, buf, tag_stack, b"url")?;
                                        if !u.is_empty() {
                                            url = Some(u);
                                        }
                                    }
                                    _ => {
                                        skip_checked_element(reader, buf, tag_stack, &rname)?;
                                    }
                                }
                            }
                            Event::End(re) => {
                                finish_end_tag(tag_stack, re.name().as_ref(), b"release")?;
                                break;
                            }
                            Event::Eof => {
                                return Err(ComponentAbort::Malformed("EOF in <release>"));
                            }
                            _ => {}
                        }
                    }

                    if !version.is_empty() {
                        let (desc_md, _) = desc_slot.into_pair();
                        out.push(ReleaseInfo {
                            version,
                            timestamp,
                            date,
                            url,
                            description_md: desc_md,
                        });
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::Empty(e) => {
                if e.name().as_ref() == b"release" {
                    let version = attr_value(&e, b"version").unwrap_or_default();
                    if !version.is_empty() {
                        out.push(ReleaseInfo {
                            version,
                            timestamp: attr_i64(&e, b"timestamp"),
                            date: attr_value(&e, b"date"),
                            url: None,
                            description_md: None,
                        });
                    }
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"releases");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <releases>")),
            _ => {}
        }
    }
}

fn parse_content_rating<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    rating_type: String,
) -> Result<ContentRating, ComponentAbort> {
    let mut rating = ContentRating {
        rating_type,
        attributes: BTreeMap::new(),
    };

    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == b"content_attribute" {
                    let attr_id = attr_value(&e, b"id").unwrap_or_default();
                    let val = read_simple_text(reader, buf, tag_stack, b"content_attribute")?;
                    if !attr_id.is_empty() && !val.is_empty() {
                        rating.attributes.insert(attr_id, val);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::End(e) => {
                finish_end_tag(tag_stack, e.name().as_ref(), b"content_rating")?;
                return Ok(rating);
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <content_rating>")),
            _ => {}
        }
    }
}

fn parse_branding<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    primary_color: &mut Option<String>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == b"color" {
                    let ctype = attr_value(&e, b"type");
                    let val = read_simple_text(reader, buf, tag_stack, b"color")?;
                    if ctype.as_deref() == Some("primary")
                        && !val.is_empty()
                        && primary_color.is_none()
                    {
                        *primary_color = Some(val);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"branding");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <branding>")),
            _ => {}
        }
    }
}

fn parse_custom<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    _skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    out: &mut BTreeMap<String, String>,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                tag_stack.push(&name)?;
                if name.as_slice() == b"value" {
                    let key = attr_value(&e, b"key").unwrap_or_default();
                    let val = read_simple_text(reader, buf, tag_stack, b"value")?;
                    if !key.is_empty() {
                        out.insert(key, val);
                    }
                } else {
                    skip_checked_element(reader, buf, tag_stack, &name)?;
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), b"custom");
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in <custom>")),
            _ => {}
        }
    }
}

/// List context inside `<description>` HTML rendering.
#[derive(Debug, Clone, Copy)]
enum ListMode {
    Unordered,
    Ordered(usize),
}

/// Parse `<description>` supporting both catalog-level `<description xml:lang="...">`
/// and metainfo per-element `<p xml:lang="...">` / `<li xml:lang="...">` filtering,
/// rendering `<p>`, `<ul>`, `<ol>`, `<li>`, `<em>`, `<code>`, and `<heading>` into clean Markdown.
fn parse_description<R: BufRead>(
    root_lang: LangMatch,
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    locale: &LocaleChain,
    slot: &mut LocalizedSlot,
) -> Result<(), ComponentAbort> {
    let (root_untagged, root_rank) = match root_lang {
        LangMatch::Untagged(r) => (true, r),
        LangMatch::Matched(r) => (false, r),
        LangMatch::Skip => {
            skip_via_read_to_end(reader, skip_buf, tag_stack, b"description")?;
            return Ok(());
        }
    };

    // Track untagged C blocks separately from localized child blocks (for per-element xml:lang).
    let mut c_md = String::new();
    let mut loc_md = String::new();
    let mut loc_best_rank: usize = usize::MAX;
    let mut list_stack: Vec<ListMode> = Vec::new();

    parse_description_children(
        reader,
        buf,
        skip_buf,
        tag_stack,
        b"description",
        locale,
        root_untagged,
        root_rank,
        &mut list_stack,
        &mut c_md,
        &mut loc_md,
        &mut loc_best_rank,
    )?;

    let c_trimmed = c_md.trim().to_string();
    let loc_trimmed = loc_md.trim().to_string();

    if root_untagged {
        if !c_trimmed.is_empty() {
            slot.insert(true, locale.c_rank(), c_trimmed);
        }
        if !loc_trimmed.is_empty() && loc_best_rank < locale.c_rank() {
            slot.insert(false, loc_best_rank, loc_trimmed);
        }
    } else if !loc_trimmed.is_empty() {
        slot.insert(false, root_rank, loc_trimmed);
    } else if !c_trimmed.is_empty() {
        slot.insert(false, root_rank, c_trimmed);
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn parse_description_children<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    parent_tag: &[u8],
    locale: &LocaleChain,
    parent_untagged: bool,
    parent_rank: usize,
    list_stack: &mut Vec<ListMode>,
    c_md: &mut String,
    loc_md: &mut String,
    loc_best_rank: &mut usize,
) -> Result<(), ComponentAbort> {
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let tag = TagBuf::from_slice(e.name().as_ref());
                tag_stack.push(tag.as_slice())?;

                let (is_c_target, eff_rank) = if parent_untagged {
                    match attr_lang_match(&e, locale) {
                        LangMatch::Untagged(r) => (true, r),
                        LangMatch::Matched(r) => (r == locale.c_rank(), r),
                        LangMatch::Skip => {
                            skip_via_read_to_end(reader, skip_buf, tag_stack, tag.as_slice())?;
                            continue;
                        }
                    }
                } else {
                    (false, parent_rank)
                };

                match tag.as_slice() {
                    b"ul" => {
                        list_stack.push(ListMode::Unordered);
                        parse_description_children(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"ul",
                            locale,
                            parent_untagged,
                            parent_rank,
                            list_stack,
                            c_md,
                            loc_md,
                            loc_best_rank,
                        )?;
                        list_stack.pop();
                        append_list_gap(c_md, loc_md, list_stack.is_empty());
                    }
                    b"ol" => {
                        list_stack.push(ListMode::Ordered(0));
                        parse_description_children(
                            reader,
                            buf,
                            skip_buf,
                            tag_stack,
                            b"ol",
                            locale,
                            parent_untagged,
                            parent_rank,
                            list_stack,
                            c_md,
                            loc_md,
                            loc_best_rank,
                        )?;
                        list_stack.pop();
                        append_list_gap(c_md, loc_md, list_stack.is_empty());
                    }
                    b"li" => {
                        let inline = read_inline_markdown(reader, buf, tag_stack, b"li")?;
                        if !inline.is_empty() {
                            let indent = "  ".repeat(list_stack.len().saturating_sub(1));
                            let bullet = match list_stack.last_mut() {
                                Some(ListMode::Ordered(n)) => {
                                    *n += 1;
                                    format!("{indent}{n}. ")
                                }
                                _ => format!("{indent}- "),
                            };
                            let target = select_md_target(
                                is_c_target,
                                eff_rank,
                                c_md,
                                loc_md,
                                loc_best_rank,
                            );
                            target.push_str(&bullet);
                            target.push_str(&inline);
                            target.push('\n');
                        }
                    }
                    b"heading" => {
                        let inline = read_inline_markdown(reader, buf, tag_stack, b"heading")?;
                        if !inline.is_empty() {
                            let target = select_md_target(
                                is_c_target,
                                eff_rank,
                                c_md,
                                loc_md,
                                loc_best_rank,
                            );
                            if !target.is_empty() && !target.ends_with("\n\n") {
                                if !target.ends_with('\n') {
                                    target.push('\n');
                                }
                                target.push('\n');
                            }
                            target.push_str("### ");
                            target.push_str(&inline);
                            target.push_str("\n\n");
                        }
                    }
                    b"p" | b"P" => {
                        let inline = read_inline_markdown(reader, buf, tag_stack, tag.as_slice())?;
                        if !inline.is_empty() {
                            let target = select_md_target(
                                is_c_target,
                                eff_rank,
                                c_md,
                                loc_md,
                                loc_best_rank,
                            );
                            if !target.is_empty() && !target.ends_with("\n\n") {
                                if !target.ends_with('\n') {
                                    target.push('\n');
                                }
                                target.push('\n');
                            }
                            target.push_str(&inline);
                            target.push_str("\n\n");
                        }
                    }
                    _ => {
                        // Gracefully extract inline text from unexpected tags (e.g. Cyrillic `<р>` seen in F45)
                        let inline = read_inline_markdown(reader, buf, tag_stack, tag.as_slice())?;
                        if !inline.is_empty() {
                            let target = select_md_target(
                                is_c_target,
                                eff_rank,
                                c_md,
                                loc_md,
                                loc_best_rank,
                            );
                            target.push_str(&inline);
                            target.push_str("\n\n");
                        }
                    }
                }
            }
            Event::End(e) => {
                return finish_end_tag(tag_stack, e.name().as_ref(), parent_tag);
            }
            Event::Text(t) => {
                if t.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::CData(c) => {
                if c.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF inside <description>")),
            _ => {}
        }
    }
}

fn select_md_target<'a>(
    is_c_target: bool,
    eff_rank: usize,
    c_md: &'a mut String,
    loc_md: &'a mut String,
    loc_best_rank: &mut usize,
) -> &'a mut String {
    if is_c_target {
        c_md
    } else {
        if eff_rank < *loc_best_rank {
            // Higher priority locale discovered within per-element <description>; reset lower-rank buffer
            if *loc_best_rank != usize::MAX {
                loc_md.clear();
            }
            *loc_best_rank = eff_rank;
        }
        loc_md
    }
}

fn append_list_gap(c_md: &mut String, loc_md: &mut String, at_root_list: bool) {
    if !at_root_list {
        return;
    }
    if !c_md.is_empty() && !c_md.ends_with("\n\n") {
        c_md.push('\n');
    }
    if !loc_md.is_empty() && !loc_md.ends_with("\n\n") {
        loc_md.push('\n');
    }
}

/// Read inline content inside `<p>`, `<li>`, or `<heading>`, rendering nested `<em>` and `<code>`
/// into Markdown while properly unescaping XML entities and normalizing whitespace.
fn read_inline_markdown<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    end_tag: &[u8],
) -> Result<String, ComponentAbort> {
    let mut out = String::new();
    let mut in_code: usize = 0;
    let mut in_em: usize = 0;
    let mut raw_bytes_seen: usize = 0;
    let base_depth = tag_stack.depth();

    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                let tag = e.name().as_ref().to_vec();
                tag_stack.push(&tag)?;
                match tag.as_slice() {
                    b"em" => {
                        in_em += 1;
                        if in_em == 1 {
                            out.push('*');
                        }
                    }
                    b"code" => {
                        in_code += 1;
                        if in_code == 1 {
                            out.push('`');
                        }
                    }
                    _ => {}
                }
            }
            Event::End(e) => {
                let ename = e.name();
                let ebytes = ename.as_ref();
                if tag_stack.depth() == base_depth && ebytes == end_tag {
                    let _ = tag_stack.pop_matches(end_tag);
                    break;
                }
                if !tag_stack.pop_matches(ebytes) {
                    if ebytes == b"component" {
                        return Err(ComponentAbort::AlreadyClosedComponent);
                    }
                    return Err(ComponentAbort::Malformed("mismatched inline end tag"));
                }
                match ebytes {
                    b"em" => {
                        if in_em == 1 {
                            out.push('*');
                        }
                        in_em = in_em.saturating_sub(1);
                    }
                    b"code" => {
                        if in_code == 1 {
                            out.push('`');
                        }
                        in_code = in_code.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            Event::Text(t) => {
                if t.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                raw_bytes_seen += t.len();
                if raw_bytes_seen > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                let decoded = t
                    .xml_content()
                    .map_err(|e| ComponentAbort::XmlError(e.to_string()))?;
                let unescaped = quick_xml::escape::unescape(&decoded);
                let text_ref = match &unescaped {
                    Ok(s) => s.as_ref(),
                    Err(_) => decoded.as_ref(),
                };
                push_inline_text(&mut out, text_ref, in_code > 0);
            }
            Event::CData(c) => {
                if c.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                raw_bytes_seen += c.len();
                if raw_bytes_seen > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                let decoded = c
                    .decode()
                    .map_err(|e| ComponentAbort::XmlError(e.to_string()))?;
                push_inline_text(&mut out, &decoded, in_code > 0);
            }
            Event::GeneralRef(r) => {
                let resolved = resolve_entity(&r)?;
                raw_bytes_seen += resolved.len();
                if raw_bytes_seen > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                push_inline_text(&mut out, &resolved, in_code > 0);
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in inline description")),
            _ => {}
        }
    }

    Ok(out.trim().to_string())
}

fn push_inline_text(out: &mut String, text: &str, preserve_ws: bool) {
    if preserve_ws {
        out.push_str(text);
        return;
    }
    let mut prev_ws = out.ends_with(' ');
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
}

/// Read simple leaf element text (handling entities & CDATA) up to its closing tag.
fn read_simple_text<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    end_tag: &[u8],
) -> Result<String, ComponentAbort> {
    let mut out = String::new();
    let mut nested = 0usize;

    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Text(t) => {
                if t.len() > MAX_TEXT_NODE_BYTES || out.len() + t.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                let decoded = t
                    .xml_content()
                    .map_err(|e| ComponentAbort::XmlError(e.to_string()))?;
                let unescaped = quick_xml::escape::unescape(&decoded);
                let text_ref = match &unescaped {
                    Ok(s) => s.as_ref(),
                    Err(_) => decoded.as_ref(),
                };
                out.push_str(text_ref);
            }
            Event::CData(c) => {
                if c.len() > MAX_TEXT_NODE_BYTES || out.len() + c.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                let decoded = c
                    .decode()
                    .map_err(|e| ComponentAbort::XmlError(e.to_string()))?;
                out.push_str(&decoded);
            }
            Event::GeneralRef(r) => {
                let resolved = resolve_entity(&r)?;
                if out.len() + resolved.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
                out.push_str(&resolved);
            }
            Event::Start(e) => {
                tag_stack.push(e.name().as_ref())?;
                nested += 1;
            }
            Event::End(e) => {
                let ebytes = e.name().as_ref().to_vec();
                if nested == 0 {
                    finish_end_tag(tag_stack, &ebytes, end_tag)?;
                    break;
                }
                nested -= 1;
                if !tag_stack.pop_matches(&ebytes) {
                    if ebytes.as_slice() == b"component" {
                        return Err(ComponentAbort::AlreadyClosedComponent);
                    }
                    return Err(ComponentAbort::Malformed(
                        "mismatched nested end tag in leaf",
                    ));
                }
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in text element")),
            _ => {}
        }
    }

    Ok(out.trim().to_string())
}

/// Skip a non-matching localized element zero-allocation via `Reader::read_to_end_into()`.
fn skip_via_read_to_end<R: BufRead>(
    reader: &mut Reader<R>,
    skip_buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    tag_name: &[u8],
) -> Result<(), ComponentAbort> {
    reader
        .read_to_end_into(quick_xml::name::QName(tag_name), skip_buf)
        .map_err(|err| match err {
            quick_xml::Error::Io(io_err) => {
                ComponentAbort::Io(std::io::Error::new(io_err.kind(), io_err.to_string()))
            }
            other => ComponentAbort::XmlError(other.to_string()),
        })?;
    let _ = tag_stack.pop_matches(tag_name);
    Ok(())
}

/// Skip an unrecognized element while still enforcing `MAX_NESTING_DEPTH` and `MAX_TEXT_NODE_BYTES`.
fn skip_checked_element<R: BufRead>(
    reader: &mut Reader<R>,
    buf: &mut Vec<u8>,
    tag_stack: &mut TagStack,
    end_tag: &[u8],
) -> Result<(), ComponentAbort> {
    let base_depth = tag_stack.depth();
    loop {
        buf.clear();
        match read_event_checked(reader, buf)? {
            Event::Start(e) => {
                tag_stack.push(e.name().as_ref())?;
            }
            Event::End(e) => {
                let ebytes = e.name().as_ref().to_vec();
                if tag_stack.depth() == base_depth && ebytes.as_slice() == end_tag {
                    let _ = tag_stack.pop_matches(end_tag);
                    return Ok(());
                }
                if !tag_stack.pop_matches(&ebytes) {
                    if ebytes.as_slice() == b"component" {
                        return Err(ComponentAbort::AlreadyClosedComponent);
                    }
                    return Err(ComponentAbort::Malformed(
                        "mismatched end tag in skipped element",
                    ));
                }
            }
            Event::Text(t) => {
                if t.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::CData(c) => {
                if c.len() > MAX_TEXT_NODE_BYTES {
                    return Err(ComponentAbort::MaxTextExceeded);
                }
            }
            Event::Eof => return Err(ComponentAbort::Malformed("EOF in skipped element")),
            _ => {}
        }
    }
}

fn finish_end_tag(
    tag_stack: &mut TagStack,
    actual: &[u8],
    expected: &[u8],
) -> Result<(), ComponentAbort> {
    if actual == expected && tag_stack.pop_matches(expected) {
        return Ok(());
    }
    if actual == b"component" {
        return Err(ComponentAbort::AlreadyClosedComponent);
    }
    Err(ComponentAbort::Malformed("mismatched closing tag"))
}

fn read_event_checked<'b, R: BufRead>(
    reader: &mut Reader<R>,
    buf: &'b mut Vec<u8>,
) -> Result<Event<'b>, ComponentAbort> {
    reader.read_event_into(buf).map_err(|err| match err {
        quick_xml::Error::Io(io_err) => {
            ComponentAbort::Io(std::io::Error::new(io_err.kind(), io_err.to_string()))
        }
        other => ComponentAbort::XmlError(other.to_string()),
    })
}

/// Resolve predefined XML entities & numeric character references safely (zero DTD expansion).
fn resolve_entity(r: &BytesRef<'_>) -> Result<String, ComponentAbort> {
    if let Ok(Some(ch)) = r.resolve_char_ref() {
        return Ok(ch.to_string());
    }
    let name = r
        .decode()
        .map_err(|e| ComponentAbort::XmlError(e.to_string()))?;
    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(&name) {
        return Ok(resolved.to_string());
    }
    let html_fallback = match name.as_ref() {
        "nbsp" => Some("\u{00a0}"),
        "mdash" => Some("\u{2014}"),
        "ndash" => Some("\u{2013}"),
        "hellip" => Some("\u{2026}"),
        "copy" => Some("\u{00a9}"),
        "reg" => Some("\u{00ae}"),
        "trade" => Some("\u{2122}"),
        "lsquo" => Some("\u{2018}"),
        "rsquo" => Some("\u{2019}"),
        "ldquo" => Some("\u{201c}"),
        "rdquo" => Some("\u{201d}"),
        _ => None,
    };
    if let Some(val) = html_fallback {
        Ok(val.to_string())
    } else {
        // Unknown / custom entity: emit literally without expanding (DTD billion-laughs protection)
        Ok(format!("&{name};"))
    }
}

fn attr_value(start: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    for attr in start.attributes().flatten() {
        if attr.key.as_ref() == key
            && let Ok(val) = attr.unescape_value()
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn attr_lang_match(start: &BytesStart<'_>, locale: &LocaleChain) -> LangMatch {
    for attr in start.attributes().flatten() {
        let k = attr.key.as_ref();
        if k == b"xml:lang" || k == b"lang" {
            let trimmed = trim_ascii_bytes(attr.value.as_ref());
            if trimmed.is_empty() {
                return LangMatch::Untagged(locale.c_rank());
            }
            return match locale.rank_bytes(trimmed) {
                Some(r) => LangMatch::Matched(r),
                None => LangMatch::Skip,
            };
        }
    }
    LangMatch::Untagged(locale.c_rank())
}

fn attr_u32(start: &BytesStart<'_>, key: &[u8]) -> Option<u32> {
    attr_value(start, key).and_then(|v| v.trim().parse::<u32>().ok())
}

fn attr_i64(start: &BytesStart<'_>, key: &[u8]) -> Option<i64> {
    attr_value(start, key).and_then(|v| v.trim().parse::<i64>().ok())
}

/// Parse `"[(108, 236, 156), (0, 0, 0)]"` -> `Some("#6cec9c")`.
fn parse_first_rgb_tuple(raw: &str) -> Option<String> {
    let start = raw.find('(')?;
    let rest = &raw[start + 1..];
    let end = rest.find(')')?;
    let mut parts = rest[..end].split(',');
    let r: u8 = parts.next()?.trim().parse().ok()?;
    let g: u8 = parts.next()?.trim().parse().ok()?;
    let b: u8 = parts.next()?.trim().parse().ok()?;
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Helper to read a file or stream with transparent decompression into a `Vec<u8>`
/// (used internally by overlay loaders).
pub(crate) fn read_maybe_compressed(path: &Path) -> Result<Vec<u8>, AppStreamError> {
    let file = File::open(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buffered = BufReader::with_capacity(64 * 1024, file);
    let comp = detect_compression(path, &mut buffered)?;
    let mut out = Vec::new();
    match comp {
        Compression::Plain => {
            buffered
                .read_to_end(&mut out)
                .map_err(|source| AppStreamError::IoPath {
                    path: path.to_path_buf(),
                    source,
                })?;
        }
        Compression::Gzip => {
            let mut dec = MultiGzDecoder::new(buffered);
            dec.read_to_end(&mut out)
                .map_err(|source| AppStreamError::IoPath {
                    path: path.to_path_buf(),
                    source,
                })?;
        }
        Compression::Zstd => {
            let mut dec = zstd::stream::read::Decoder::new(buffered).map_err(|source| {
                AppStreamError::IoPath {
                    path: path.to_path_buf(),
                    source,
                }
            })?;
            dec.read_to_end(&mut out)
                .map_err(|source| AppStreamError::IoPath {
                    path: path.to_path_buf(),
                    source,
                })?;
        }
    }
    Ok(out)
}
