// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Loaders & validators for Boreal curated data assets:
//! - `cli-overlay.json` / `cli-overlay.json.zst` (+ optional `~/.config/boreal/cli-overlay.toml`)
//! - `id-equivalences.json` (Fedora OCI <-> Flathub ID & case reconciliation)
//! - `curated.d/*.yaml` storefront tabs & Fedora SIG starter stacks.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use boreal_core::{CliOverlayEntry, strip_desktop_suffix};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::AppStreamError;
use crate::parser::read_maybe_compressed;

// ============================================================================
// 1. CLI Overlay Loader (`cli-overlay.json` / `.json.zst` + user `.toml`)
// ============================================================================

/// Load `CliOverlayEntry` records from a `.json`, `.json.zst`, `.json.gz`, or `.toml` file.
pub fn load_cli_overlay(path: &Path) -> Result<Vec<CliOverlayEntry>, AppStreamError> {
    let is_toml = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));

    if is_toml {
        let content = fs::read_to_string(path).map_err(|source| AppStreamError::IoPath {
            path: path.to_path_buf(),
            source,
        })?;
        return parse_cli_overlay_toml(&content);
    }

    let raw = read_maybe_compressed(path)?;
    let entries: Vec<CliOverlayEntry> = serde_json::from_slice(&raw)?;
    validate_cli_overlay(&entries)?;
    Ok(entries)
}

/// Load the base system `cli-overlay.json[.zst]` and merge an optional user TOML override
/// (e.g., `~/.config/boreal/cli-overlay.toml`). Matching `rpm` entries are replaced by user
/// overrides; new user entries are appended.
pub fn load_cli_overlay_with_user_override(
    system_path: &Path,
    user_toml_path: Option<&Path>,
) -> Result<Vec<CliOverlayEntry>, AppStreamError> {
    let mut entries = load_cli_overlay(system_path)?;
    let Some(user_path) = user_toml_path else {
        return Ok(entries);
    };
    if !user_path.is_file() {
        return Ok(entries);
    }

    let user_content = fs::read_to_string(user_path).map_err(|source| AppStreamError::IoPath {
        path: user_path.to_path_buf(),
        source,
    })?;
    let user_entries = parse_cli_overlay_toml(&user_content)?;

    let mut by_rpm: HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.rpm.to_ascii_lowercase(), i))
        .collect();

    for user_entry in user_entries {
        let key = user_entry.rpm.to_ascii_lowercase();
        if let Some(&idx) = by_rpm.get(&key) {
            entries[idx] = user_entry;
        } else {
            let idx = entries.len();
            by_rpm.insert(key, idx);
            entries.push(user_entry);
        }
    }

    Ok(entries)
}

fn validate_cli_overlay(entries: &[CliOverlayEntry]) -> Result<(), AppStreamError> {
    for (idx, entry) in entries.iter().enumerate() {
        if entry.rpm.trim().is_empty() {
            return Err(AppStreamError::Validation(format!(
                "cli-overlay entry #{idx} has empty rpm name"
            )));
        }
        if entry.name.trim().is_empty() {
            return Err(AppStreamError::Validation(format!(
                "cli-overlay entry '{}' has empty display name",
                entry.rpm
            )));
        }
        if entry.summary.trim().is_empty() {
            return Err(AppStreamError::Validation(format!(
                "cli-overlay entry '{}' has empty summary",
                entry.rpm
            )));
        }
    }
    Ok(())
}

/// Parse user `~/.config/boreal/cli-overlay.toml` containing `[[tool]]` or `[[entries]]` tables.
pub fn parse_cli_overlay_toml(input: &str) -> Result<Vec<CliOverlayEntry>, AppStreamError> {
    let mut entries = Vec::new();
    let mut current: Option<BTreeMap<String, TomlValue>> = None;
    let lines: Vec<&str> = input.lines().collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        let line_no = idx + 1;
        let line = strip_toml_comment(lines[idx]).trim();
        idx += 1;
        if line.is_empty() {
            continue;
        }

        if line.starts_with("[[") && line.ends_with("]]") {
            let table_name = line[2..line.len() - 2].trim();
            if !matches!(
                table_name,
                "tool" | "tools" | "entry" | "entries" | "cli_tools"
            ) {
                return Err(AppStreamError::Toml {
                    line: line_no,
                    message: format!("unsupported table header [[{table_name}]]"),
                });
            }
            if let Some(map) = current.take() {
                entries.push(build_cli_entry_from_toml(map, line_no)?);
            }
            current = Some(BTreeMap::new());
            continue;
        }

        let Some(ref mut map) = current else {
            return Err(AppStreamError::Toml {
                line: line_no,
                message: "key-value pair outside [[tool]] table".into(),
            });
        };

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(AppStreamError::Toml {
                line: line_no,
                message: "expected key = value".into(),
            });
        };
        let key = raw_key.trim().to_string();
        let mut val_str = raw_val.trim().to_string();

        // Support multi-line arrays `[ ... ]`
        if val_str.starts_with('[') && !array_closed(&val_str) {
            while idx < lines.len() {
                let next = strip_toml_comment(lines[idx]).trim();
                idx += 1;
                if !next.is_empty() {
                    val_str.push(' ');
                    val_str.push_str(next);
                }
                if array_closed(&val_str) {
                    break;
                }
            }
        }

        let parsed = parse_toml_value(&val_str, line_no)?;
        map.insert(key, parsed);
    }

    if let Some(map) = current.take() {
        entries.push(build_cli_entry_from_toml(map, lines.len().max(1))?);
    }

    validate_cli_overlay(&entries)?;
    Ok(entries)
}

#[derive(Debug)]
enum TomlValue {
    Str(String),
    Int(u64),
    Array(Vec<String>),
}

fn build_cli_entry_from_toml(
    mut map: BTreeMap<String, TomlValue>,
    line: usize,
) -> Result<CliOverlayEntry, AppStreamError> {
    let take_req_str =
        |m: &mut BTreeMap<String, TomlValue>, k: &str| -> Result<String, AppStreamError> {
            match m.remove(k) {
                Some(TomlValue::Str(s)) if !s.trim().is_empty() => Ok(s),
                _ => Err(AppStreamError::Toml {
                    line,
                    message: format!("missing required string field '{k}'"),
                }),
            }
        };
    let take_opt_str =
        |m: &mut BTreeMap<String, TomlValue>, k: &str| -> Result<Option<String>, AppStreamError> {
            match m.remove(k) {
                None => Ok(None),
                Some(TomlValue::Str(s)) => Ok(Some(s)),
                Some(_) => Err(AppStreamError::Toml {
                    line,
                    message: format!("field '{k}' must be a string"),
                }),
            }
        };
    let take_vec =
        |m: &mut BTreeMap<String, TomlValue>, k: &str| -> Result<Vec<String>, AppStreamError> {
            match m.remove(k) {
                None => Ok(Vec::new()),
                Some(TomlValue::Array(v)) => Ok(v),
                Some(_) => Err(AppStreamError::Toml {
                    line,
                    message: format!("field '{k}' must be an array of strings"),
                }),
            }
        };

    let rpm = take_req_str(&mut map, "rpm")?;
    let name = take_req_str(&mut map, "name")?;
    let summary = take_req_str(&mut map, "summary")?;
    let homebrew = take_opt_str(&mut map, "homebrew")?;
    let binaries = take_vec(&mut map, "binaries")?;
    let categories = take_vec(&mut map, "categories")?;
    let tags = take_vec(&mut map, "tags")?;
    let homepage = take_opt_str(&mut map, "homepage")?;
    let example = take_opt_str(&mut map, "example")?;
    let pop_tier = match map.remove("pop_tier") {
        None => 3,
        Some(TomlValue::Int(n)) if n <= u8::MAX as u64 => n as u8,
        Some(_) => {
            return Err(AppStreamError::Toml {
                line,
                message: "field 'pop_tier' must be an integer 0..=255".into(),
            });
        }
    };

    Ok(CliOverlayEntry {
        rpm,
        homebrew,
        name,
        binaries,
        categories,
        tags,
        summary,
        homepage,
        example,
        pop_tier,
    })
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn array_closed(s: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut depth = 0i32;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
        }
    }
    depth <= 0
}

fn parse_toml_value(raw: &str, line: usize) -> Result<TomlValue, AppStreamError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let items = split_quoted_items(inner, line)?;
        return Ok(TomlValue::Array(items));
    }
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        return Ok(TomlValue::Str(unquote_scalar(trimmed, line)?));
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return Ok(TomlValue::Int(n));
    }
    Err(AppStreamError::Toml {
        line,
        message: format!("invalid value '{trimmed}'"),
    })
}

// ============================================================================
// 2. Fedora OCI <-> Flathub ID Equivalence Loader (`id-equivalences.json`)
// ============================================================================

/// A canonical AppStream ID paired with known Fedora OCI / legacy / case-mismatch aliases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdEquivalence {
    pub canonical_id: String,
    pub aliases: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Top-level JSON structure of `data/id-equivalences.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdEquivalenceFile {
    pub schema_version: u32,
    pub equivalences: Vec<IdEquivalence>,
}

/// Fast O(1) lookup map for canonical ID reconciliation across Fedora OCI, Flathub, and RPM.
#[derive(Debug, Default, Clone)]
pub struct IdEquivalenceMap {
    /// Exact stripped ID -> canonical ID.
    exact_to_canonical: HashMap<String, String>,
    /// Case-folded stripped ID -> canonical ID.
    lower_to_canonical: HashMap<String, String>,
    /// Canonical ID -> all aliases.
    canonical_to_aliases: HashMap<String, Vec<String>>,
    /// Original entries.
    entries: Vec<IdEquivalence>,
}

impl IdEquivalenceMap {
    pub fn from_entries(entries: Vec<IdEquivalence>) -> Result<Self, AppStreamError> {
        let mut map = Self::default();
        for entry in entries {
            let canon = strip_desktop_suffix(entry.canonical_id.trim()).to_string();
            if canon.is_empty() {
                return Err(AppStreamError::Validation(
                    "id-equivalences entry has empty canonical_id".into(),
                ));
            }
            map.exact_to_canonical.insert(canon.clone(), canon.clone());
            map.lower_to_canonical
                .insert(canon.to_ascii_lowercase(), canon.clone());

            let alias_slot = map.canonical_to_aliases.entry(canon.clone()).or_default();
            for alias in &entry.aliases {
                let a = strip_desktop_suffix(alias.trim()).to_string();
                if a.is_empty() {
                    continue;
                }
                map.exact_to_canonical.insert(a.clone(), canon.clone());
                map.lower_to_canonical
                    .insert(a.to_ascii_lowercase(), canon.clone());
                if !alias_slot.contains(&a) {
                    alias_slot.push(a);
                }
            }
            map.entries.push(entry);
        }
        Ok(map)
    }

    /// Resolve `id` (with or without `.desktop` suffix) to its canonical ID if present.
    pub fn canonical_for(&self, id: &str) -> Option<&str> {
        let stripped = strip_desktop_suffix(id.trim());
        if let Some(exact) = self.exact_to_canonical.get(stripped) {
            return Some(exact.as_str());
        }
        self.lower_to_canonical
            .get(&stripped.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Returns true if `a` and `b` represent the same application (directly or via equivalence map).
    pub fn are_equivalent(&self, a: &str, b: &str) -> bool {
        let sa = strip_desktop_suffix(a.trim());
        let sb = strip_desktop_suffix(b.trim());
        if sa.eq_ignore_ascii_case(sb) {
            return true;
        }
        let ca = self.canonical_for(sa).unwrap_or(sa);
        let cb = self.canonical_for(sb).unwrap_or(sb);
        ca.eq_ignore_ascii_case(cb)
    }

    /// All registered aliases for a canonical ID.
    pub fn aliases_for(&self, canonical_id: &str) -> &[String] {
        let stripped = strip_desktop_suffix(canonical_id.trim());
        self.canonical_to_aliases
            .get(stripped)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[IdEquivalence] {
        &self.entries
    }
}

/// Load `data/id-equivalences.json` (plain or compressed) into an [`IdEquivalenceMap`].
pub fn load_id_equivalences(path: &Path) -> Result<IdEquivalenceMap, AppStreamError> {
    let raw = read_maybe_compressed(path)?;
    let parsed: IdEquivalenceFile = serde_json::from_slice(&raw)?;
    if parsed.schema_version != 1 {
        return Err(AppStreamError::Validation(format!(
            "unsupported id-equivalences schema_version {} (expected 1)",
            parsed.schema_version
        )));
    }
    IdEquivalenceMap::from_entries(parsed.equivalences)
}

// ============================================================================
// 3. Curated Storefront YAML Loader (`curated.d/*.yaml`)
// ============================================================================

/// Hero banner definition for a curated storefront tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedHero {
    pub app_id: String,
    pub headline: String,
    #[serde(default)]
    pub tagline: Option<String>,
    #[serde(default)]
    pub accent_color: Option<String>,
}

/// A curated storefront section (grid, horizontal row, starter stack, or CLI grid).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedSection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub cli_tools: Vec<String>,
    #[serde(default)]
    pub vendor_apps: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
}

fn default_layout() -> String {
    "grid".to_string()
}

/// Top-level curated storefront tab loaded from `curated.d/*.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedTab {
    pub schema_version: u32,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub audience: Option<String>,
    #[serde(default)]
    pub hero: Option<CuratedHero>,
    pub sections: Vec<CuratedSection>,
}

/// Validate a parsed [`CuratedTab`] against Boreal's schema invariants.
pub fn validate_curated_tab(tab: &CuratedTab) -> Result<(), AppStreamError> {
    if tab.schema_version != 1 {
        return Err(AppStreamError::Validation(format!(
            "curated tab '{}' has unsupported schema_version {} (expected 1)",
            tab.id, tab.schema_version
        )));
    }
    if tab.id.trim().is_empty() {
        return Err(AppStreamError::Validation(
            "curated tab id must not be empty".into(),
        ));
    }
    if tab.title.trim().is_empty() {
        return Err(AppStreamError::Validation(format!(
            "curated tab '{}' title must not be empty",
            tab.id
        )));
    }
    if let Some(hero) = &tab.hero
        && (hero.app_id.trim().is_empty() || hero.headline.trim().is_empty())
    {
        return Err(AppStreamError::Validation(format!(
            "curated tab '{}' hero requires non-empty app_id and headline",
            tab.id
        )));
    }
    if tab.sections.is_empty() {
        return Err(AppStreamError::Validation(format!(
            "curated tab '{}' must define at least one section",
            tab.id
        )));
    }

    let mut seen_sections = BTreeSet::new();
    for sec in &tab.sections {
        if sec.id.trim().is_empty() || sec.title.trim().is_empty() {
            return Err(AppStreamError::Validation(format!(
                "curated tab '{}' contains a section with empty id or title",
                tab.id
            )));
        }
        if !seen_sections.insert(sec.id.clone()) {
            return Err(AppStreamError::Validation(format!(
                "curated tab '{}' has duplicate section id '{}'",
                tab.id, sec.id
            )));
        }
        if !matches!(
            sec.layout.as_str(),
            "grid" | "row" | "starter_stack" | "cli_grid"
        ) {
            return Err(AppStreamError::Validation(format!(
                "curated tab '{}' section '{}' has invalid layout '{}'",
                tab.id, sec.id, sec.layout
            )));
        }
        if sec.apps.is_empty()
            && sec.cli_tools.is_empty()
            && sec.vendor_apps.is_empty()
            && sec.categories.is_empty()
        {
            return Err(AppStreamError::Validation(format!(
                "curated tab '{}' section '{}' must include apps, cli_tools, vendor_apps, or categories",
                tab.id, sec.id
            )));
        }
    }

    Ok(())
}

/// Load and validate a single `curated.d/*.yaml` file.
pub fn load_curated_tab_file(path: &Path) -> Result<CuratedTab, AppStreamError> {
    let content = fs::read_to_string(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    let tab = parse_curated_tab_yaml(&content)?;
    validate_curated_tab(&tab)?;
    Ok(tab)
}

/// Load and validate all `*.yaml` / `*.yml` files in a `curated.d/` directory.
/// Invalid files are logged via `tracing::warn!` and skipped (non-fatal live reload fallback).
pub fn load_curated_tabs_dir(dir: &Path) -> Result<Vec<CuratedTab>, AppStreamError> {
    let entries = fs::read_dir(dir).map_err(|source| AppStreamError::IoPath {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut files: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                })
        })
        .collect();
    files.sort();

    let mut tabs = Vec::new();
    for file in files {
        match load_curated_tab_file(&file) {
            Ok(tab) => tabs.push(tab),
            Err(err) => {
                warn!(path = %file.display(), error = %err, "skipping invalid curated tab YAML");
            }
        }
    }

    tabs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    Ok(tabs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecList {
    None,
    Apps,
    CliTools,
    VendorApps,
    Categories,
}

/// Pure-Rust streaming YAML parser tailored to Boreal's `curated.d/*.yaml` schema.
pub fn parse_curated_tab_yaml(input: &str) -> Result<CuratedTab, AppStreamError> {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum TopBlock {
        Root,
        Hero,
        Sections,
    }

    let mut schema_version: Option<u32> = None;
    let mut id = String::new();
    let mut title = String::new();
    let mut subtitle: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut order: i32 = 0;
    let mut audience: Option<String> = None;
    let mut hero: Option<CuratedHero> = None;
    let mut sections: Vec<CuratedSection> = Vec::new();

    let mut top_block = TopBlock::Root;
    let mut sec_list = SecList::None;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let stripped = strip_yaml_comment(raw_line);
        if stripped.trim().is_empty() {
            continue;
        }
        let indent = stripped.bytes().take_while(|&b| b == b' ').count();
        if stripped.as_bytes().get(indent) == Some(&b'\t') {
            return Err(AppStreamError::Yaml {
                line: line_no,
                message: "tabs are not allowed for YAML indentation".into(),
            });
        }
        let content = stripped[indent..].trim_end();
        if content == "---" || content == "..." {
            continue;
        }

        if indent == 0 {
            sec_list = SecList::None;
            let (k, v) = split_yaml_kv(content, line_no)?;
            match k {
                "schema_version" => {
                    top_block = TopBlock::Root;
                    schema_version = Some(v.parse::<u32>().map_err(|_| AppStreamError::Yaml {
                        line: line_no,
                        message: format!("invalid schema_version '{v}'"),
                    })?);
                }
                "id" => {
                    top_block = TopBlock::Root;
                    id = parse_yaml_scalar(v, line_no)?;
                }
                "title" => {
                    top_block = TopBlock::Root;
                    title = parse_yaml_scalar(v, line_no)?;
                }
                "subtitle" => {
                    top_block = TopBlock::Root;
                    subtitle = Some(parse_yaml_scalar(v, line_no)?);
                }
                "icon" => {
                    top_block = TopBlock::Root;
                    icon = Some(parse_yaml_scalar(v, line_no)?);
                }
                "order" => {
                    top_block = TopBlock::Root;
                    order = v.parse::<i32>().map_err(|_| AppStreamError::Yaml {
                        line: line_no,
                        message: format!("invalid order '{v}'"),
                    })?;
                }
                "audience" => {
                    top_block = TopBlock::Root;
                    audience = Some(parse_yaml_scalar(v, line_no)?);
                }
                "hero" => {
                    top_block = TopBlock::Hero;
                    if hero.is_none() {
                        hero = Some(CuratedHero {
                            app_id: String::new(),
                            headline: String::new(),
                            tagline: None,
                            accent_color: None,
                        });
                    }
                }
                "sections" => {
                    top_block = TopBlock::Sections;
                }
                other => {
                    return Err(AppStreamError::Yaml {
                        line: line_no,
                        message: format!("unknown top-level key '{other}'"),
                    });
                }
            }
            continue;
        }

        match top_block {
            TopBlock::Hero => {
                let (k, v) = split_yaml_kv(content, line_no)?;
                let val = parse_yaml_scalar(v, line_no)?;
                let h = hero.as_mut().ok_or_else(|| AppStreamError::Yaml {
                    line: line_no,
                    message: "hero block uninitialized".into(),
                })?;
                match k {
                    "app_id" => h.app_id = val,
                    "headline" => h.headline = val,
                    "tagline" => h.tagline = Some(val),
                    "accent_color" => h.accent_color = Some(val),
                    other => {
                        return Err(AppStreamError::Yaml {
                            line: line_no,
                            message: format!("unknown hero key '{other}'"),
                        });
                    }
                }
            }
            TopBlock::Sections => {
                if let Some(after_dash) = content.strip_prefix("- ") {
                    if indent <= 2 {
                        // Start a new section entry (`  - id: ...`)
                        sec_list = SecList::None;
                        let mut sec = CuratedSection {
                            id: String::new(),
                            title: String::new(),
                            subtitle: None,
                            layout: default_layout(),
                            badge: None,
                            apps: Vec::new(),
                            cli_tools: Vec::new(),
                            vendor_apps: Vec::new(),
                            categories: Vec::new(),
                        };
                        let rest = after_dash.trim();
                        if !rest.is_empty() {
                            let (k, v) = split_yaml_kv(rest, line_no)?;
                            apply_section_kv(&mut sec, k, v, line_no, &mut sec_list)?;
                        }
                        sections.push(sec);
                    } else {
                        // List item belonging to `apps:`, `cli_tools:`, or `categories:`
                        let item = parse_yaml_scalar(after_dash.trim(), line_no)?;
                        let sec = sections.last_mut().ok_or_else(|| AppStreamError::Yaml {
                            line: line_no,
                            message: "list item outside any section".into(),
                        })?;
                        match sec_list {
                            SecList::Apps => sec.apps.push(item),
                            SecList::CliTools => sec.cli_tools.push(item),
                            SecList::VendorApps => sec.vendor_apps.push(item),
                            SecList::Categories => sec.categories.push(item),
                            SecList::None => {
                                return Err(AppStreamError::Yaml {
                                    line: line_no,
                                    message: "unexpected sequence item in section".into(),
                                });
                            }
                        }
                    }
                } else {
                    sec_list = SecList::None;
                    let (k, v) = split_yaml_kv(content, line_no)?;
                    let sec = sections.last_mut().ok_or_else(|| AppStreamError::Yaml {
                        line: line_no,
                        message: "section property before first '- ' item".into(),
                    })?;
                    apply_section_kv(sec, k, v, line_no, &mut sec_list)?;
                }
            }
            TopBlock::Root => {
                return Err(AppStreamError::Yaml {
                    line: line_no,
                    message: "unexpected indented line at top level".into(),
                });
            }
        }
    }

    let tab = CuratedTab {
        schema_version: schema_version.unwrap_or(0),
        id,
        title,
        subtitle,
        icon,
        order,
        audience,
        hero,
        sections,
    };
    validate_curated_tab(&tab)?;
    Ok(tab)
}

fn apply_section_kv(
    sec: &mut CuratedSection,
    key: &str,
    val: &str,
    line_no: usize,
    sec_list: &mut SecList,
) -> Result<(), AppStreamError> {
    match key {
        "id" => {
            sec.id = parse_yaml_scalar(val, line_no)?;
            *sec_list = SecList::None;
        }
        "title" => {
            sec.title = parse_yaml_scalar(val, line_no)?;
            *sec_list = SecList::None;
        }
        "subtitle" => {
            sec.subtitle = Some(parse_yaml_scalar(val, line_no)?);
            *sec_list = SecList::None;
        }
        "layout" => {
            sec.layout = parse_yaml_scalar(val, line_no)?;
            *sec_list = SecList::None;
        }
        "badge" => {
            sec.badge = Some(parse_yaml_scalar(val, line_no)?);
            *sec_list = SecList::None;
        }
        "apps" => {
            if !val.is_empty() {
                sec.apps.extend(parse_yaml_inline_list(val, line_no)?);
                *sec_list = SecList::None;
            } else {
                *sec_list = SecList::Apps;
            }
        }
        "cli_tools" => {
            if !val.is_empty() {
                sec.cli_tools.extend(parse_yaml_inline_list(val, line_no)?);
                *sec_list = SecList::None;
            } else {
                *sec_list = SecList::CliTools;
            }
        }
        "vendor_apps" => {
            if !val.is_empty() {
                sec.vendor_apps
                    .extend(parse_yaml_inline_list(val, line_no)?);
                *sec_list = SecList::None;
            } else {
                *sec_list = SecList::VendorApps;
            }
        }
        "categories" => {
            if !val.is_empty() {
                sec.categories.extend(parse_yaml_inline_list(val, line_no)?);
                *sec_list = SecList::None;
            } else {
                *sec_list = SecList::Categories;
            }
        }
        other => {
            return Err(AppStreamError::Yaml {
                line: line_no,
                message: format!("unknown section key '{other}'"),
            });
        }
    }
    Ok(())
}

fn split_yaml_kv(line: &str, line_no: usize) -> Result<(&str, &str), AppStreamError> {
    let Some((k, v)) = line.split_once(':') else {
        return Err(AppStreamError::Yaml {
            line: line_no,
            message: format!("expected 'key: value', got '{line}'"),
        });
    };
    Ok((k.trim(), v.trim()))
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' if idx == 0 || bytes[idx - 1].is_ascii_whitespace() => {
                    return &line[..idx];
                }
                _ => {}
            }
        }
    }
    line
}

fn parse_yaml_scalar(raw: &str, line: usize) -> Result<String, AppStreamError> {
    let trimmed = raw.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        unquote_scalar(trimmed, line).map_err(|e| match e {
            AppStreamError::Toml { line, message } => AppStreamError::Yaml { line, message },
            other => other,
        })
    } else {
        Ok(trimmed.to_string())
    }
}

fn parse_yaml_inline_list(raw: &str, line: usize) -> Result<Vec<String>, AppStreamError> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(AppStreamError::Yaml {
            line,
            message: format!("expected inline YAML sequence '[...]', got '{trimmed}'"),
        });
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    split_quoted_items(inner, line).map_err(|e| match e {
        AppStreamError::Toml { line, message } => AppStreamError::Yaml { line, message },
        other => other,
    })
}

fn split_quoted_items(inner: &str, line: usize) -> Result<Vec<String>, AppStreamError> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_double {
            cur.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            cur.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                cur.push(ch);
            }
            '\'' => {
                in_single = true;
                cur.push(ch);
            }
            ',' => {
                let t = cur.trim();
                if !t.is_empty() {
                    items.push(unquote_or_plain(t, line)?);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }

    let t = cur.trim();
    if !t.is_empty() {
        items.push(unquote_or_plain(t, line)?);
    }
    Ok(items)
}

fn unquote_or_plain(s: &str, line: usize) -> Result<String, AppStreamError> {
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        unquote_scalar(s, line)
    } else {
        Ok(s.to_string())
    }
}

fn unquote_scalar(s: &str, line: usize) -> Result<String, AppStreamError> {
    if s.starts_with('\'') && s.ends_with('\'') {
        return Ok(s[1..s.len() - 1].replace("''", "'"));
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    return Err(AppStreamError::Toml {
                        line,
                        message: format!("unsupported escape sequence '\\{other}'"),
                    });
                }
                None => {
                    return Err(AppStreamError::Toml {
                        line,
                        message: "trailing backslash in string".into(),
                    });
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}
