// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline third-party licence explorer data generated reproducibly from
//! `Cargo.lock`/`cargo metadata` and bundled `THIRD-PARTY-NOTICES.md`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const EMBEDDED_LICENSES_JSON: &str = include_str!("../../../data/third-party-licenses.json");

/// One dependency or system-library entry in the licence explorer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThirdPartyPackage {
    pub name: String,
    pub version: String,
    pub license: String,
    /// `"direct"`, `"transitive"` or `"system"`.
    pub dependency_kind: String,
    pub bundled: bool,
    #[serde(default)]
    pub upstream_url: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub source_availability: String,
    #[serde(default)]
    pub license_text_ids: Vec<String>,
    #[serde(default)]
    pub copyright_notices: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

/// Complete bundled licence data set (deduplicated licence texts + packages).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThirdPartyLicenseData {
    pub schema_version: u32,
    pub document_version: String,
    pub last_updated: String,
    pub generated_from: String,
    pub packages: Vec<ThirdPartyPackage>,
    /// Deduplicated licence text storage keyed by content identifier.
    pub license_texts: BTreeMap<String, String>,
}

static LICENSE_DATA: OnceLock<ThirdPartyLicenseData> = OnceLock::new();

/// Return the bundled offline licence dataset.
pub fn third_party_license_data() -> &'static ThirdPartyLicenseData {
    LICENSE_DATA.get_or_init(|| {
        serde_json::from_str(EMBEDDED_LICENSES_JSON)
            .expect("embedded data/third-party-licenses.json must be valid JSON")
    })
}

/// Look up one deduplicated licence text by its content identifier.
pub fn license_text(id: &str) -> Option<&'static str> {
    third_party_license_data()
        .license_texts
        .get(id)
        .map(String::as_str)
}

/// All deduplicated licence texts attached to a package, in stored order.
pub fn license_texts_for(pkg: &ThirdPartyPackage) -> Vec<&'static str> {
    pkg.license_text_ids
        .iter()
        .filter_map(|id| license_text(id))
        .collect()
}

/// Case-insensitive token search across package name, version, SPDX expression,
/// dependency kind, copyright notices and notes. Every whitespace-separated token
/// must match at least one field.
pub fn package_matches_query(pkg: &ThirdPartyPackage, query: &str) -> bool {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let mut haystack = String::new();
    haystack.push_str(&pkg.name);
    haystack.push(' ');
    haystack.push_str(&pkg.version);
    haystack.push(' ');
    haystack.push_str(&pkg.license);
    haystack.push(' ');
    haystack.push_str(&pkg.dependency_kind);
    haystack.push(' ');
    haystack.push_str(if pkg.bundled { "bundled" } else { "system" });
    haystack.push(' ');
    haystack.push_str(&pkg.source_availability);
    haystack.push(' ');
    haystack.push_str(&pkg.notes);
    for notice in &pkg.copyright_notices {
        haystack.push(' ');
        haystack.push_str(notice);
    }
    let haystack = haystack.to_ascii_lowercase();
    tokens.iter().all(|t| haystack.contains(t))
}

/// Return packages matching a query, optionally filtered by an exact SPDX expression
/// and/or dependency kind (`"direct"`, `"transitive"`, `"system"`), sorted alphabetically.
pub fn filter_packages<'a>(
    data: &'a ThirdPartyLicenseData,
    query: &str,
    license_filter: Option<&str>,
    kind_filter: Option<&str>,
) -> Vec<&'a ThirdPartyPackage> {
    let mut out: Vec<&ThirdPartyPackage> = data
        .packages
        .iter()
        .filter(|p| package_matches_query(p, query))
        .filter(|p| license_filter.is_none_or(|f| p.license.eq_ignore_ascii_case(f)))
        .filter(|p| {
            kind_filter.is_none_or(|k| {
                k.eq_ignore_ascii_case("all") || p.dependency_kind.eq_ignore_ascii_case(k)
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.version.cmp(&b.version))
            .then_with(|| a.dependency_kind.cmp(&b.dependency_kind))
    });
    out
}

/// Unique sorted SPDX licence expressions present in the package list.
pub fn unique_license_expressions(data: &ThirdPartyLicenseData) -> Vec<String> {
    let set: BTreeSet<String> = data.packages.iter().map(|p| p.license.clone()).collect();
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_license_data_parses_and_resolves_all_texts() {
        let data = third_party_license_data();
        assert_eq!(data.schema_version, 1);
        assert_eq!(data.document_version, "1.0");
        assert_eq!(data.last_updated, "2026-12-23");
        assert!(data.packages.len() > 300);
        assert!(!data.license_texts.is_empty());
        for pkg in &data.packages {
            for id in &pkg.license_text_ids {
                assert!(
                    data.license_texts.contains_key(id),
                    "{} {} references missing licence text {id}",
                    pkg.name,
                    pkg.version
                );
            }
            if pkg.upstream_url.as_deref().is_some() {
                assert!(pkg.upstream_url.as_deref().unwrap().starts_with("https://"));
            }
            assert!(
                matches!(
                    pkg.dependency_kind.as_str(),
                    "direct" | "transitive" | "system"
                ),
                "unexpected dependency kind {}",
                pkg.dependency_kind
            );
        }
        let serde_pkg = data.packages.iter().find(|p| p.name == "serde").unwrap();
        assert!(serde_pkg.bundled);
        assert!(matches!(
            serde_pkg.dependency_kind.as_str(),
            "direct" | "transitive"
        ));
        assert!(!license_texts_for(serde_pkg).is_empty());
        let gtk = data
            .packages
            .iter()
            .find(|p| p.name == "gtk4" && p.dependency_kind == "system")
            .unwrap();
        assert!(!gtk.bundled);
        // MPL-2.0 obligations are preserved in the generated notice data.
        let nucleo = data
            .packages
            .iter()
            .find(|p| p.name == "nucleo-matcher")
            .unwrap();
        assert!(nucleo.license.contains("MPL-2.0"));
        assert!(nucleo.source_availability.contains("MPL-2.0"));
    }

    #[test]
    fn search_and_filters_are_case_insensitive_and_alphabetical() {
        let data = third_party_license_data();
        let serde_hits = filter_packages(data, "SERDE", None, None);
        assert!(serde_hits.iter().any(|p| p.name == "serde"));
        let direct = filter_packages(data, "", None, Some("direct"));
        assert!(!direct.is_empty());
        assert!(direct.iter().all(|p| p.dependency_kind == "direct"));
        assert!(
            direct
                .windows(2)
                .all(|w| w[0].name.to_ascii_lowercase() <= w[1].name.to_ascii_lowercase())
        );
        let system = filter_packages(data, "gtk4", None, Some("system"));
        assert!(system.iter().any(|p| p.name == "gtk4"));
        let mpl = filter_packages(data, "", Some("MPL-2.0"), None);
        assert!(mpl.iter().any(|p| p.name == "nucleo-matcher"));
        assert!(!unique_license_expressions(data).is_empty());
        // Every licence text can be looked up by id.
        let first_id = data.license_texts.keys().next().unwrap();
        assert!(license_text(first_id).is_some());
    }
}
