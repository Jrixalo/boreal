// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-dependency Fluent (`.ftl`) localization engine & RTL Unicode Bidi isolation.
//!
//! Supports:
//! - Standard Fluent `.ftl` syntax: `key = value`, multi-line continuations, `{ $var }`
//!   interpolation, and CLDR plural / variant select expressions (`{ $count -> [one] ... *[other] ... }`).
//! - Built-in compiled fallback bundles via `include_str!` for `en-US` (default), `es` (Spanish),
//!   and `ar` (Arabic RTL), plus runtime loading from `/usr/share/boreal/locales/` or `./data/locales/`.
//! - RTL detection (`is_rtl_locale`) and Unicode Bidirectional Isolate wrapping (`isolate_ltr` using
//!   LRI `\u{2066}` .. PDI `\u{2069}` and `isolate_first_strong` using FSI `\u{2068}` .. PDI `\u{2069}`)
//!   with Trojan Source / stray bidi control stripping so RTL interfaces never scramble CLI commands,
//!   package NEVRAs, file paths, or SHA-256 hashes.
//! - Locale-aware IEC byte formatting and localized trust/confinement labels.

use crate::model::{ConfinementTier, TrustTier};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Unicode Left-to-Right Isolate (`U+2066`).
pub const LRI: char = '\u{2066}';
/// Unicode Right-to-Left Isolate (`U+2067`).
pub const RLI: char = '\u{2067}';
/// Unicode First Strong Isolate (`U+2068`).
pub const FSI: char = '\u{2068}';
/// Unicode Pop Directional Isolate (`U+2069`).
pub const PDI: char = '\u{2069}';

/// Default system install directory for runtime Fluent `.ftl` locale bundles.
pub const SYSTEM_LOCALES_DIR: &str = "/usr/share/boreal/locales";
/// Default local workspace/dev directory for runtime Fluent `.ftl` locale bundles.
pub const LOCAL_LOCALES_DIR: &str = "./data/locales";

const BUNDLED_EN_US: &str = include_str!("../../../data/locales/en-US/boreal.ftl");
const BUNDLED_ES: &str = include_str!("../../../data/locales/es/boreal.ftl");
const BUNDLED_AR: &str = include_str!("../../../data/locales/ar/boreal.ftl");

/// Errors produced when parsing a Fluent `.ftl` bundle.
#[derive(Debug, Error)]
pub enum I18nError {
    #[error("invalid Fluent syntax at line {line}: {detail}")]
    Syntax { line: usize, detail: String },
    #[error("failed to read locale bundle at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// CLDR cardinal plural categories supported by Fluent select expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluralCategory {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl PluralCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

/// Typed argument passed to [`FluentBundle::format`].
#[derive(Debug, Clone, PartialEq)]
pub enum FluentValue {
    /// Plain string value.
    String(String),
    /// Signed integer value (eligible for CLDR plural selection).
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// Technical token (CLI command, NEVRA, path, SHA-256) automatically wrapped in
    /// Unicode LRI..PDI (`\u{2066}...\u{2069}`) during formatting.
    Ltr(String),
}

impl FluentValue {
    /// Construct an LTR-isolated technical value (command, NEVRA, path, SHA-256 hash).
    pub fn ltr(token: impl Into<String>) -> Self {
        Self::Ltr(token.into())
    }

    fn as_display_string(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Int(n) => n.to_string(),
            Self::Float(f) => f.to_string(),
            Self::Ltr(s) => isolate_ltr(s),
        }
    }
}

impl From<&str> for FluentValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_string())
    }
}

impl From<String> for FluentValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<i64> for FluentValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for FluentValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<u64> for FluentValue {
    fn from(value: u64) -> Self {
        Self::Int(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<u32> for FluentValue {
    fn from(value: u32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<usize> for FluentValue {
    fn from(value: usize) -> Self {
        Self::Int(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<f64> for FluentValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternPart {
    Text(String),
    Var(String),
    Select {
        var: String,
        variants: Vec<SelectVariant>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SelectVariant {
    key: String,
    is_default: bool,
    pattern: Vec<PatternPart>,
}

/// Parsed Fluent `.ftl` message bundle with automatic `en-US` fallback chain.
#[derive(Debug, Clone)]
pub struct FluentBundle {
    locale: String,
    messages: HashMap<String, Vec<PatternPart>>,
    fallback: Option<Box<FluentBundle>>,
}

impl FluentBundle {
    /// Parse a single Fluent `.ftl` document into a standalone bundle (no fallback chain).
    pub fn parse(locale: &str, ftl_source: &str) -> Result<Self, I18nError> {
        let messages = parse_ftl(ftl_source)?;
        Ok(Self {
            locale: normalize_locale_tag(locale),
            messages,
            fallback: None,
        })
    }

    /// Load a locale bundle from runtime directories (`/usr/share/boreal/locales`,
    /// `./data/locales`) with compiled-in `include_str!` fallback (`en-US`, `es`, `ar`)
    /// and automatic `en-US` message fallback for any missing key.
    pub fn load(locale: &str) -> Self {
        let dirs = [Path::new(LOCAL_LOCALES_DIR), Path::new(SYSTEM_LOCALES_DIR)];
        Self::load_from_dirs(locale, &dirs)
    }

    /// Load a locale bundle searching `search_dirs` first, falling back to compiled-in
    /// bundles and chaining `en-US` as the ultimate fallback.
    pub fn load_from_dirs(locale: &str, search_dirs: &[&Path]) -> Self {
        let normalized = normalize_locale_tag(locale);
        let en_fallback = Self::bundled_en_us();

        if let Some(bundle) = try_load_locale_from_dirs(&normalized, search_dirs) {
            return if primary_lang_subtag(&bundle.locale) == "en"
                && bundle.locale.eq_ignore_ascii_case("en-US")
            {
                bundle
            } else {
                bundle.with_fallback(en_fallback)
            };
        }

        if let Some(bundled) = load_bundled_locale(&normalized) {
            return if bundled.locale.eq_ignore_ascii_case("en-US") {
                bundled
            } else {
                bundled.with_fallback(en_fallback)
            };
        }

        en_fallback
    }

    /// Load the bundle matching the current process environment (`LC_ALL`/`LC_MESSAGES`/`LANG`).
    pub fn load_system() -> Self {
        Self::load(&detect_system_locale())
    }

    /// Return the built-in compiled `en-US` bundle directly.
    pub fn bundled_en_us() -> Self {
        Self::parse("en-US", BUNDLED_EN_US).expect("bundled en-US boreal.ftl must be valid")
    }

    /// Return the built-in compiled `es` bundle chained to `en-US`.
    pub fn bundled_es() -> Self {
        Self::parse("es", BUNDLED_ES)
            .expect("bundled es boreal.ftl must be valid")
            .with_fallback(Self::bundled_en_us())
    }

    /// Return the built-in compiled `ar` bundle chained to `en-US`.
    pub fn bundled_ar() -> Self {
        Self::parse("ar", BUNDLED_AR)
            .expect("bundled ar boreal.ftl must be valid")
            .with_fallback(Self::bundled_en_us())
    }

    /// Attach a fallback bundle used whenever a message ID is absent from `self`.
    pub fn with_fallback(mut self, fallback: FluentBundle) -> Self {
        self.fallback = Some(Box::new(fallback));
        self
    }

    /// Active normalized BCP-47 locale tag (e.g., `"en-US"`, `"es"`, `"ar"`).
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Returns `true` if this bundle's active locale is Right-to-Left (e.g., Arabic, Hebrew).
    pub fn is_rtl(&self) -> bool {
        is_rtl_locale(&self.locale)
    }

    /// Returns `true` if `key` exists in this bundle or its fallback chain.
    pub fn has_message(&self, key: &str) -> bool {
        self.messages.contains_key(key)
            || self
                .fallback
                .as_deref()
                .is_some_and(|fb| fb.has_message(key))
    }

    /// Return the number of message entries defined directly in this bundle (excluding fallback).
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Format a parameter-free message by key, falling back to `en-US` or the raw key if unknown.
    pub fn get(&self, key: &str) -> String {
        self.format(key, &[])
    }

    /// Format a message by key with typed interpolation / plural selector arguments.
    pub fn format(&self, key: &str, args: &[(&str, FluentValue)]) -> String {
        if let Some(parts) = self.messages.get(key) {
            return render_parts(parts, &self.locale, args);
        }
        if let Some(fb) = &self.fallback {
            return fb.format(key, args);
        }
        key.to_string()
    }

    /// Convenience helper for wrapping technical tokens (commands, paths, NEVRAs, hashes)
    /// in Unicode LRI..PDI isolate marks.
    pub fn isolate_token(&self, token: &str) -> String {
        if self.is_rtl() {
            isolate_ltr(token)
        } else {
            token.to_string()
        }
    }

    /// Locale-aware binary IEC byte formatting (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
    pub fn format_bytes(&self, bytes: u64) -> String {
        format_bytes_localized(bytes, &self.locale)
    }

    /// Localized label for a 4-Pillar [`TrustTier`].
    pub fn trust_tier_label(&self, tier: TrustTier) -> String {
        let key = match tier {
            TrustTier::Tier1OfficialOrVerifiedFoss => "trust-tier-1",
            TrustTier::Tier2VerifiedUpstreamBinary => "trust-tier-2",
            TrustTier::Tier3CommunityPackaged => "trust-tier-3",
            TrustTier::Tier4UnreviewedThirdParty => "trust-tier-4",
            TrustTier::Tier5UnverifiedLocal => "trust-tier-5",
        };
        self.get(key)
    }

    /// Localized label for an Anti-Paradox [`ConfinementTier`].
    pub fn confinement_label(&self, tier: ConfinementTier) -> String {
        let key = match tier {
            ConfinementTier::StrictSandbox => "confinement-strict",
            ConfinementTier::ScopedSandboxTight => "confinement-tight",
            ConfinementTier::ScopedSandboxBroad => "confinement-broad",
            ConfinementTier::EscapeCapableSandbox => "confinement-escape",
            ConfinementTier::UnsandboxedHost => "confinement-host",
            ConfinementTier::Unknown => "confinement-unknown",
        };
        self.get(key)
    }
}

/// Detect whether a BCP-47 or POSIX locale identifier uses a Right-to-Left script.
///
/// Recognizes Arabic (`ar`), Hebrew (`he`, legacy `iw`), Persian/Farsi (`fa`), Urdu (`ur`),
/// as well as Pashto (`ps`), Sindhi (`sd`), Uyghur (`ug`), and Yiddish (`yi`).
pub fn is_rtl_locale(lang: &str) -> bool {
    matches!(
        primary_lang_subtag(lang).as_str(),
        "ar" | "he" | "iw" | "fa" | "ur" | "ps" | "sd" | "ug" | "yi"
    )
}

/// Wrap a technical LTR token (CLI command, package NEVRA, filesystem path, SHA-256 hash)
/// in Unicode Left-to-Right Isolate (`\u{2066}` .. `\u{2069}`, LRI..PDI) marks so RTL
/// interfaces never reorder punctuation, flags, slashes, or version segments.
///
/// Strips any embedded Unicode bidirectional override/isolate control characters before
/// wrapping to prevent Trojan Source / bidi breakout attacks from untrusted metadata.
pub fn isolate_ltr(token: &str) -> String {
    let sanitized = strip_bidi_controls(token);
    let mut out = String::with_capacity(sanitized.len() + 6);
    out.push(LRI);
    out.push_str(&sanitized);
    out.push(PDI);
    out
}

/// Wrap an arbitrary string in Unicode First Strong Isolate (`\u{2068}` .. `\u{2069}`, FSI..PDI)
/// marks after stripping stray bidi override/isolate controls.
pub fn isolate_first_strong(token: &str) -> String {
    let sanitized = strip_bidi_controls(token);
    let mut out = String::with_capacity(sanitized.len() + 6);
    out.push(FSI);
    out.push_str(&sanitized);
    out.push(PDI);
    out
}

/// Format an unsigned byte count with locale-aware decimal formatting and RTL LTR-isolation.
///
/// - `en-US` / default: `.` decimal separator (`12.4 MiB`, `2.50 GiB`)
/// - `es` / continental European locales: `,` decimal separator (`12,4 MiB`, `2,50 GiB`)
/// - RTL locales (`ar`, `he`, `fa`, `ur`): wrapped in Unicode LRI..PDI (`\u{2066}12.4 MiB\u{2069}`)
///   so numbers and IEC unit suffixes never scramble in Right-to-Left text flow.
pub fn format_bytes_localized(bytes: u64, locale: &str) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    let raw = if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    };

    let lang = primary_lang_subtag(locale);
    let formatted = if matches!(
        lang.as_str(),
        "es" | "de" | "fr" | "it" | "pt" | "nl" | "pl"
    ) {
        raw.replace('.', ",")
    } else {
        raw
    };

    if is_rtl_locale(locale) {
        isolate_ltr(&formatted)
    } else {
        formatted
    }
}

/// Compute the CLDR cardinal [`PluralCategory`] for `n` in `locale`.
pub fn plural_category(locale: &str, n: u64) -> PluralCategory {
    match primary_lang_subtag(locale).as_str() {
        "ar" => {
            if n == 0 {
                PluralCategory::Zero
            } else if n == 1 {
                PluralCategory::One
            } else if n == 2 {
                PluralCategory::Two
            } else {
                let mod100 = n % 100;
                if (3..=10).contains(&mod100) {
                    PluralCategory::Few
                } else if (11..=99).contains(&mod100) {
                    PluralCategory::Many
                } else {
                    PluralCategory::Other
                }
            }
        }
        "es" | "en" | "de" | "it" | "nl" | "pt" | "he" | "iw" => {
            if n == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
        "fr" => {
            if n == 0 || n == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
        _ => {
            if n == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
    }
}

/// Detect preferred user locale from standard POSIX environment variables, defaulting to `en-US`.
pub fn detect_system_locale() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        if let Ok(raw) = std::env::var(var) {
            let first = raw.split(':').next().unwrap_or("").trim();
            if first.is_empty() || first.eq_ignore_ascii_case("C") || first.starts_with("POSIX") {
                continue;
            }
            return normalize_locale_tag(first);
        }
    }
    "en-US".to_string()
}

/// Normalize POSIX/BCP-47 locale tags (e.g. `es_ES.UTF-8` -> `es-ES`, `ar_SA@euro` -> `ar-SA`).
pub fn normalize_locale_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("C")
        || trimmed.eq_ignore_ascii_case("POSIX")
    {
        return "en-US".to_string();
    }
    let without_encoding = trimmed
        .split(['.', '@'])
        .next()
        .unwrap_or(trimmed)
        .replace('_', "-");
    let mut parts = without_encoding.split('-').filter(|p| !p.is_empty());
    let Some(lang) = parts.next() else {
        return "en-US".to_string();
    };
    let mut out = lang.to_ascii_lowercase();
    for seg in parts {
        out.push('-');
        if seg.len() == 2 && seg.bytes().all(|b| b.is_ascii_alphabetic()) {
            out.push_str(&seg.to_ascii_uppercase());
        } else {
            out.push_str(seg);
        }
    }
    out
}

fn primary_lang_subtag(lang: &str) -> String {
    lang.trim()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn strip_bidi_controls(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            )
        })
        .collect()
}

fn locale_candidates(normalized: &str) -> Vec<String> {
    let mut cands = Vec::new();
    if !normalized.is_empty() {
        cands.push(normalized.to_string());
    }
    let primary = primary_lang_subtag(normalized);
    if !primary.is_empty() && !cands.iter().any(|c| c.eq_ignore_ascii_case(&primary)) {
        cands.push(primary.clone());
    }
    if primary == "en" && !cands.iter().any(|c| c == "en-US") {
        cands.push("en-US".to_string());
    }
    cands
}

fn try_load_locale_from_dirs(normalized: &str, search_dirs: &[&Path]) -> Option<FluentBundle> {
    for cand in locale_candidates(normalized) {
        for dir in search_dirs {
            let path = dir.join(&cand).join("boreal.ftl");
            if let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(bundle) = FluentBundle::parse(&cand, &content)
            {
                return Some(bundle);
            }
        }
    }
    None
}

fn load_bundled_locale(normalized: &str) -> Option<FluentBundle> {
    match primary_lang_subtag(normalized).as_str() {
        "ar" => FluentBundle::parse("ar", BUNDLED_AR).ok(),
        "es" => FluentBundle::parse("es", BUNDLED_ES).ok(),
        "en" => FluentBundle::parse("en-US", BUNDLED_EN_US).ok(),
        _ => None,
    }
}

// ============================================================================
// Fluent `.ftl` Parser & Renderer
// ============================================================================

fn parse_ftl(source: &str) -> Result<HashMap<String, Vec<PatternPart>>, I18nError> {
    let lines: Vec<&str> = source.lines().collect();
    let mut messages = HashMap::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw_line = lines[idx];
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }

        let start_line_num = idx + 1;
        let Some((lhs, rhs)) = raw_line.split_once('=') else {
            return Err(I18nError::Syntax {
                line: start_line_num,
                detail: format!("expected 'key = value', got '{trimmed}'"),
            });
        };

        let key = lhs.trim();
        if !is_valid_ftl_key(key) {
            return Err(I18nError::Syntax {
                line: start_line_num,
                detail: format!("invalid message identifier '{key}'"),
            });
        }

        let mut value_buf = String::new();
        let first_val = rhs.trim_start();
        if !first_val.is_empty() {
            value_buf.push_str(first_val);
        }

        let mut brace_depth = net_brace_delta(first_val);
        idx += 1;

        while idx < lines.len() {
            let next_line = lines[idx];
            let next_trimmed = next_line.trim();

            if brace_depth > 0 {
                if !value_buf.is_empty() {
                    value_buf.push('\n');
                }
                value_buf.push_str(next_line);
                brace_depth += net_brace_delta(next_line);
                idx += 1;
                continue;
            }

            if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
                break;
            }
            if next_line.starts_with(' ') || next_line.starts_with('\t') {
                if !value_buf.is_empty() {
                    value_buf.push('\n');
                }
                value_buf.push_str(next_trimmed);
                brace_depth += net_brace_delta(next_trimmed);
                idx += 1;
            } else {
                break;
            }
        }

        if brace_depth != 0 {
            return Err(I18nError::Syntax {
                line: start_line_num,
                detail: format!("unbalanced '{{' / '}}' in message '{key}'"),
            });
        }

        let parts = parse_pattern(&value_buf, start_line_num)?;
        messages.insert(key.to_string(), parts);
    }

    Ok(messages)
}

fn is_valid_ftl_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn net_brace_delta(s: &str) -> isize {
    let mut delta = 0isize;
    for ch in s.chars() {
        match ch {
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn parse_pattern(input: &str, line: usize) -> Result<Vec<PatternPart>, I18nError> {
    let mut parts = Vec::new();
    let mut text_buf = String::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'{' {
            if !text_buf.is_empty() {
                parts.push(PatternPart::Text(std::mem::take(&mut text_buf)));
            }
            let end = find_matching_brace(input, i).ok_or_else(|| I18nError::Syntax {
                line,
                detail: "unclosed '{' placeable".to_string(),
            })?;
            let inner = &input[(i + 1)..end];
            parts.push(parse_placeable(inner, line)?);
            i = end + 1;
        } else {
            let ch = input[i..].chars().next().expect("valid utf8 boundary");
            text_buf.push(ch);
            i += ch.len_utf8();
        }
    }

    if !text_buf.is_empty() {
        parts.push(PatternPart::Text(text_buf));
    }

    Ok(parts)
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (rel_idx, ch) in s[open_idx..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open_idx + rel_idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_placeable(inner: &str, line: usize) -> Result<PatternPart, I18nError> {
    let trimmed = inner.trim();
    if let Some((selector_raw, variants_raw)) = trimmed.split_once("->") {
        let var = parse_var_name(selector_raw.trim(), line)?;
        let variants = parse_select_variants(variants_raw, line)?;
        if variants.is_empty() {
            return Err(I18nError::Syntax {
                line,
                detail: format!("select expression for '${var}' has no variants"),
            });
        }
        return Ok(PatternPart::Select { var, variants });
    }

    if let Some(rest) = trimmed.strip_prefix('$') {
        let var = parse_var_ident(rest.trim(), line)?;
        return Ok(PatternPart::Var(var));
    }

    // String literal placeable `{ "..." }`
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        return Ok(PatternPart::Text(trimmed[1..trimmed.len() - 1].to_string()));
    }

    Err(I18nError::Syntax {
        line,
        detail: format!("unsupported Fluent placeable '{{{trimmed}}}'"),
    })
}

fn parse_var_name(raw: &str, line: usize) -> Result<String, I18nError> {
    let Some(rest) = raw.strip_prefix('$') else {
        return Err(I18nError::Syntax {
            line,
            detail: format!("expected variable starting with '$', got '{raw}'"),
        });
    };
    parse_var_ident(rest.trim(), line)
}

fn parse_var_ident(ident: &str, line: usize) -> Result<String, I18nError> {
    if !is_valid_ftl_key(ident) {
        return Err(I18nError::Syntax {
            line,
            detail: format!("invalid variable identifier '${ident}'"),
        });
    }
    Ok(ident.to_string())
}

fn parse_select_variants(raw: &str, line: usize) -> Result<Vec<SelectVariant>, I18nError> {
    let mut variants = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (is_default, rest) = if let Some(stripped) = trimmed.strip_prefix('*') {
            (true, stripped.trim_start())
        } else {
            (false, trimmed)
        };

        let Some(after_open) = rest.strip_prefix('[') else {
            return Err(I18nError::Syntax {
                line,
                detail: format!("expected '[variant]' in select expression, got '{trimmed}'"),
            });
        };
        let Some((key_raw, val_raw)) = after_open.split_once(']') else {
            return Err(I18nError::Syntax {
                line,
                detail: format!("unclosed '[' in select variant '{trimmed}'"),
            });
        };

        let key = key_raw.trim().to_string();
        let pattern = parse_pattern(val_raw.trim(), line)?;
        variants.push(SelectVariant {
            key,
            is_default,
            pattern,
        });
    }
    Ok(variants)
}

fn render_parts(parts: &[PatternPart], locale: &str, args: &[(&str, FluentValue)]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            PatternPart::Text(t) => out.push_str(t),
            PatternPart::Var(name) => {
                if let Some((_, val)) = args.iter().find(|(k, _)| k == name) {
                    out.push_str(&val.as_display_string());
                } else {
                    out.push('{');
                    out.push('$');
                    out.push_str(name);
                    out.push('}');
                }
            }
            PatternPart::Select { var, variants } => {
                let chosen = choose_variant(locale, var, variants, args);
                out.push_str(&render_parts(&chosen.pattern, locale, args));
            }
        }
    }
    out
}

fn choose_variant<'a>(
    locale: &str,
    var: &str,
    variants: &'a [SelectVariant],
    args: &[(&str, FluentValue)],
) -> &'a SelectVariant {
    if let Some((_, val)) = args.iter().find(|(k, _)| *k == var) {
        match val {
            FluentValue::Int(n) => {
                let exact = n.to_string();
                if let Some(v) = variants.iter().find(|v| v.key == exact) {
                    return v;
                }
                if *n == 0
                    && let Some(v) = variants.iter().find(|v| v.key == "zero")
                {
                    return v;
                }
                let cat = plural_category(locale, n.unsigned_abs()).as_str();
                if let Some(v) = variants.iter().find(|v| v.key == cat) {
                    return v;
                }
            }
            FluentValue::Float(f) => {
                let exact = f.to_string();
                if let Some(v) = variants.iter().find(|v| v.key == exact) {
                    return v;
                }
                if (*f - 0.0).abs() < f64::EPSILON
                    && let Some(v) = variants.iter().find(|v| v.key == "zero")
                {
                    return v;
                }
                if let Some(v) = variants.iter().find(|v| v.key == "other") {
                    return v;
                }
            }
            FluentValue::String(s) | FluentValue::Ltr(s) => {
                if let Some(v) = variants.iter().find(|v| v.key == *s) {
                    return v;
                }
            }
        }
    }

    variants
        .iter()
        .find(|v| v.is_default)
        .or_else(|| variants.iter().find(|v| v.key == "other"))
        .unwrap_or(&variants[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rtl_detection_and_bidi_isolation() {
        for rtl in [
            "ar",
            "ar-SA",
            "ar_EG.UTF-8",
            "he",
            "he-IL",
            "fa",
            "fa-IR",
            "ur",
            "ur-PK",
        ] {
            assert!(is_rtl_locale(rtl), "expected {rtl} to be RTL");
        }
        for ltr in ["en-US", "en", "es", "es-MX", "fr", "de", "ja", "C", "POSIX"] {
            assert!(!is_rtl_locale(ltr), "expected {ltr} to be LTR");
        }

        let cmd = isolate_ltr("boreal install org.mozilla.firefox --source flathub");
        assert!(cmd.starts_with(LRI));
        assert!(cmd.ends_with(PDI));
        assert!(cmd.contains("boreal install org.mozilla.firefox --source flathub"));

        // Bidi override injection attempt (Trojan Source RLO \u{202E}) must be stripped!
        let hostile = "safe\u{202E}evil.rpm";
        let isolated = isolate_ltr(hostile);
        assert!(!isolated.contains('\u{202E}'));
        assert_eq!(isolated, format!("{LRI}safeevil.rpm{PDI}"));
    }

    #[test]
    fn bundled_en_es_ar_plurals_and_trust_strings() {
        let en = FluentBundle::bundled_en_us();
        let es = FluentBundle::bundled_es();
        let ar = FluentBundle::bundled_ar();

        assert!(!en.is_rtl());
        assert!(!es.is_rtl());
        assert!(ar.is_rtl());

        // English plurals
        assert_eq!(
            en.format("apps-count", &[("count", 0.into())]),
            "No applications"
        );
        assert_eq!(
            en.format("apps-count", &[("count", 1.into())]),
            "1 application"
        );
        assert_eq!(
            en.format("apps-count", &[("count", 42.into())]),
            "42 applications"
        );

        // Spanish plurals
        assert_eq!(
            es.format("apps-count", &[("count", 0.into())]),
            "Sin aplicaciones"
        );
        assert_eq!(
            es.format("apps-count", &[("count", 1.into())]),
            "1 aplicación"
        );
        assert_eq!(
            es.format("apps-count", &[("count", 7.into())]),
            "7 aplicaciones"
        );

        // Arabic CLDR 6-form plurals
        assert_eq!(
            ar.format("apps-count", &[("count", 0.into())]),
            "لا توجد تطبيقات"
        );
        assert_eq!(
            ar.format("apps-count", &[("count", 1.into())]),
            "تطبيق واحد"
        );
        assert_eq!(ar.format("apps-count", &[("count", 2.into())]), "تطبيقان");
        assert_eq!(ar.format("apps-count", &[("count", 5.into())]), "5 تطبيقات");
        assert_eq!(
            ar.format("apps-count", &[("count", 15.into())]),
            "15 تطبيقاً"
        );
        assert_eq!(
            ar.format("apps-count", &[("count", 100.into())]),
            "100 تطبيق"
        );

        // Trust tiers + Two-Lane titles present across all 3 locales
        for b in [&en, &es, &ar] {
            assert!(!b.get("lane1-title").is_empty());
            assert!(!b.get("lane2-title").is_empty());
            for tier in [
                TrustTier::Tier1OfficialOrVerifiedFoss,
                TrustTier::Tier2VerifiedUpstreamBinary,
                TrustTier::Tier3CommunityPackaged,
                TrustTier::Tier4UnreviewedThirdParty,
                TrustTier::Tier5UnverifiedLocal,
            ] {
                assert!(!b.trust_tier_label(tier).starts_with("trust-tier-"));
            }
        }

        // LTR-isolated CLI command inside Arabic RTL sentence
        let hint = ar.format(
            "cli-command-hint",
            &[("cmd", FluentValue::ltr("boreal update --lane=instant"))],
        );
        assert!(hint.contains(&format!("{LRI}boreal update --lane=instant{PDI}")));
    }

    #[test]
    fn runtime_directory_override_and_fallback_chain() {
        let tmp = TempDir::new().unwrap();
        let es_dir = tmp.path().join("es");
        std::fs::create_dir_all(&es_dir).unwrap();
        std::fs::write(
            es_dir.join("boreal.ftl"),
            "lane1-title = Carril Rápido Personalizado\n",
        )
        .unwrap();

        let bundle = FluentBundle::load_from_dirs("es_MX.UTF-8", &[tmp.path()]);
        // Custom override loaded from disk
        assert_eq!(bundle.get("lane1-title"), "Carril Rápido Personalizado");
        // Missing key falls back cleanly to en-US!
        assert_eq!(
            bundle.get("lane2-title"),
            "System Updates (Requires Reboot)"
        );
    }

    #[test]
    fn localized_byte_formatting_handles_decimal_and_rtl() {
        assert_eq!(format_bytes_localized(512, "en-US"), "512 B");
        assert_eq!(format_bytes_localized(1536, "en-US"), "1.5 KiB");
        assert_eq!(format_bytes_localized(1536, "es"), "1,5 KiB");
        let ar_size = format_bytes_localized(1536, "ar");
        assert_eq!(ar_size, format!("{LRI}1.5 KiB{PDI}"));
    }
}
