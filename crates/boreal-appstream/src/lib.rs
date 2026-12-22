// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Streaming pure-Rust AppStream XML parser, live Fedora catalog discovery,
//! and curated data loaders for the Boreal Fedora App Store.
//!
//! # Architecture
//! - [`parser`]: Zero-DOM streaming XML parser (`quick-xml` + `flate2` + `zstd`) with
//!   explicit untagged `C` vs. localized `xml:lang` precedence, 2-pass `merge="append|replace|remove"`,
//!   recursive HTML-to-Markdown `<description>` rendering, full metadata extraction,
//!   and hostile XML hardening (depth <= 32, text node <= 64 KiB, zero DTD expansion).
//! - [`discovery`]: Live Fedora 45 RPM (`swcatalog` / `app-info`) and Flatpak
//!   (System + User, both Flathub OSTree `active/` and Fedora OCI direct layouts)
//!   discovery with `(mtime_ns, file_size, blake3_hex)` fingerprinting.
//! - [`overlay`]: Curated data loaders for `cli-overlay.json[.zst]` (+ user TOML override),
//!   `id-equivalences.json` (Fedora OCI <-> Flathub ID reconciliation), and
//!   `curated.d/*.yaml` storefront definitions.

pub mod discovery;
pub mod overlay;
pub mod parser;

use std::path::PathBuf;
use thiserror::Error;

pub use discovery::{
    CatalogSource, FileFingerprint, discover_all_catalogs, discover_flatpak_catalogs,
    discover_flatpak_catalogs_in, discover_rpm_catalogs, discover_rpm_catalogs_in,
    fingerprint_file, native_flatpak_arch, quick_stat_changed,
};
pub use overlay::{
    CuratedHero, CuratedSection, CuratedTab, IdEquivalence, IdEquivalenceFile, IdEquivalenceMap,
    load_cli_overlay, load_cli_overlay_with_user_override, load_curated_tab_file,
    load_curated_tabs_dir, load_id_equivalences, parse_cli_overlay_toml, parse_curated_tab_yaml,
    validate_curated_tab,
};
pub use parser::{
    AppStreamComponent, ComponentUrls, ContentRating, FlatpakBundle, IconAsset, IconKind,
    LocaleChain, MAX_NESTING_DEPTH, MAX_TEXT_NODE_BYTES, MergeComponent, MergeKind, MergeStats,
    ParseOptions, ParsedCatalog, ProvidesInfo, ReleaseInfo, apply_merges, parse_catalog_file,
    parse_catalog_reader, parse_catalog_str,
};

/// Errors produced by `boreal-appstream`.
#[derive(Debug, Error)]
pub enum AppStreamError {
    #[error("I/O error on {path}: {source}")]
    IoPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("XML parse error: {0}")]
    Xml(String),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("TOML parse error on line {line}: {message}")]
    Toml { line: usize, message: String },

    #[error("YAML parse error on line {line}: {message}")]
    Yaml { line: usize, message: String },

    #[error("validation error: {0}")]
    Validation(String),
}

/// Aggregated result of loading and 2-pass merging a set of discovered catalogs.
#[derive(Debug, Default)]
pub struct LoadedCatalogs {
    pub components: Vec<AppStreamComponent>,
    pub merge_stats: MergeStats,
    pub total_skipped_malformed: usize,
    pub source_counts: Vec<(String, usize)>,
}

/// Parse all discovered [`CatalogSource`] files using the given [`LocaleChain`],
/// collect all `<component merge="...">` overlays across all files, and execute
/// Pass 2 merging onto base components without creating phantom apps.
pub fn load_all_catalogs(
    sources: &[CatalogSource],
    locale: &LocaleChain,
) -> Result<LoadedCatalogs, AppStreamError> {
    let mut loaded = LoadedCatalogs::default();
    let mut pending_merges: Vec<MergeComponent> = Vec::new();

    for src in sources {
        let opts = ParseOptions {
            origin: src.origin.clone(),
            source_kind: src.source_kind,
            scope: src.scope,
            locale: locale.clone(),
        };
        let parsed = parse_catalog_file(&src.xml_path, &opts)?;
        let count = parsed.components.len();
        loaded.source_counts.push((src.source_id.clone(), count));
        loaded.total_skipped_malformed += parsed.skipped_malformed;
        loaded.components.extend(parsed.components);
        pending_merges.extend(parsed.merges);
    }

    if !pending_merges.is_empty() {
        loaded.merge_stats = apply_merges(&mut loaded.components, &pending_merges);
    }

    Ok(loaded)
}

#[cfg(test)]
mod tests;
