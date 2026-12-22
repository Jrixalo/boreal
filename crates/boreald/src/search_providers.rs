// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Desktop Search Providers backed directly by Boreal's sub-10ms `SearchEngine`:
//! - `org.gnome.Shell.SearchProvider2` at `/dev/boreal/Store1/SearchProvider`
//! - `org.kde.krunner1` at `/dev/boreal/Store1/KRunner`

use crate::service::DaemonState;
use boreal_core::paths::APP_ID;
use boreal_core::{AppKind, AppRecord, SearchFilters, SearchHit};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tracing::{debug, warn};
use zbus::zvariant::{OwnedValue, Value};

pub const SEARCH_PROVIDER_PATH: &str = "/dev/boreal/Store1/SearchProvider";
pub const KRUNNER_PATH: &str = "/dev/boreal/Store1/KRunner";

const MAX_PROVIDER_RESULTS: usize = 10;

/// KDE KRunner `Match` wire tuple: `(id, text, icon_name, type, relevance, properties)`.
pub type KRunnerMatch = (
    String,
    String,
    String,
    i32,
    f64,
    HashMap<String, OwnedValue>,
);

/// KDE KRunner `Actions` wire tuple: `(id, text, icon_name)`.
pub type KRunnerAction = (String, String, String);

/// GNOME Shell SearchProvider2 D-Bus object served at `/dev/boreal/Store1/SearchProvider`.
pub struct BorealSearchProvider2 {
    state: Arc<DaemonState>,
}

impl BorealSearchProvider2 {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "org.gnome.Shell.SearchProvider2")]
impl BorealSearchProvider2 {
    #[zbus(name = "GetInitialResultSet")]
    pub(crate) async fn get_initial_result_set(&self, terms: Vec<String>) -> Vec<String> {
        self.state.idle.touch();
        let query = join_search_terms(&terms);
        if query.len() < 2 {
            return Vec::new();
        }
        let filters = SearchFilters {
            limit: MAX_PROVIDER_RESULTS,
            ..SearchFilters::default()
        };
        match self.state.search_hits(&query, &filters) {
            Ok(hits) => hits.into_iter().map(|h| h.canonical_id).collect(),
            Err(err) => {
                debug!(error = %err, query = %query, "SearchProvider2 initial search failed");
                Vec::new()
            }
        }
    }

    #[zbus(name = "GetSubsearchResultSet")]
    pub(crate) async fn get_subsearch_result_set(
        &self,
        previous_results: Vec<String>,
        terms: Vec<String>,
    ) -> Vec<String> {
        self.state.idle.touch();
        let query = join_search_terms(&terms);
        if query.is_empty() {
            return previous_results;
        }
        if query.len() < 2 {
            return Vec::new();
        }
        let filters = SearchFilters {
            limit: MAX_PROVIDER_RESULTS,
            ..SearchFilters::default()
        };
        match self.state.search_hits(&query, &filters) {
            Ok(hits) => hits.into_iter().map(|h| h.canonical_id).collect(),
            Err(err) => {
                debug!(error = %err, query = %query, "SearchProvider2 subsearch failed");
                Vec::new()
            }
        }
    }

    #[zbus(name = "GetResultMetas")]
    pub(crate) async fn get_result_metas(
        &self,
        identifiers: Vec<String>,
    ) -> Vec<HashMap<String, OwnedValue>> {
        self.state.idle.touch();
        let mut metas = Vec::with_capacity(identifiers.len());
        let _ = self.state.with_catalog(|db| {
            for id in &identifiers {
                if let Ok(Some(app)) = db.get_app_by_canonical_id(id) {
                    metas.push(build_gnome_result_meta(&app));
                }
            }
            Ok(())
        });
        metas
    }

    #[zbus(name = "ActivateResult")]
    async fn activate_result(&self, identifier: String, _terms: Vec<String>, _timestamp: u32) {
        self.state.idle.touch();
        let uri = format!("boreal://app/{}", percent_encode_uri_segment(&identifier));
        launch_boreal_gui(&uri);
    }

    #[zbus(name = "LaunchSearch")]
    async fn launch_search(&self, terms: Vec<String>, _timestamp: u32) {
        self.state.idle.touch();
        let query = join_search_terms(&terms);
        let uri = format!("boreal://search/{}", percent_encode_uri_segment(&query));
        launch_boreal_gui(&uri);
    }
}

/// KDE Plasma KRunner D-Bus runner served at `/dev/boreal/Store1/KRunner`.
pub struct BorealKRunnerProvider {
    state: Arc<DaemonState>,
}

impl BorealKRunnerProvider {
    pub fn new(state: Arc<DaemonState>) -> Self {
        Self { state }
    }
}

#[zbus::interface(name = "org.kde.krunner1")]
impl BorealKRunnerProvider {
    #[zbus(name = "Match")]
    pub(crate) async fn match_query(&self, query: String) -> Vec<KRunnerMatch> {
        self.state.idle.touch();
        let trimmed = query.trim();
        if trimmed.chars().count() < 2 {
            return Vec::new();
        }
        let filters = SearchFilters {
            limit: MAX_PROVIDER_RESULTS,
            ..SearchFilters::default()
        };
        match self.state.search_hits(trimmed, &filters) {
            Ok(hits) => format_krunner_matches(&hits, trimmed),
            Err(err) => {
                debug!(error = %err, query = %trimmed, "KRunner Match search failed");
                Vec::new()
            }
        }
    }

    #[zbus(name = "Actions")]
    pub(crate) async fn actions(&self) -> Vec<KRunnerAction> {
        self.state.idle.touch();
        krunner_default_actions()
    }

    #[zbus(name = "Run")]
    async fn run(&self, match_id: String, action_id: String) {
        self.state.idle.touch();
        let encoded = percent_encode_uri_segment(&match_id);
        let uri = if action_id == "install" {
            format!("boreal://install/{encoded}")
        } else {
            format!("boreal://app/{encoded}")
        };
        launch_boreal_gui(&uri);
    }
}

// ============================================================================
// Pure Formatting Helpers (Unit-Testable Without D-Bus)
// ============================================================================

/// Join GNOME SearchProvider2 query terms cleanly.
pub fn join_search_terms(terms: &[String]) -> String {
    terms
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build one `org.gnome.Shell.SearchProvider2.GetResultMetas` dictionary (`a{sv}`).
pub fn build_gnome_result_meta(app: &AppRecord) -> HashMap<String, OwnedValue> {
    let mut meta: HashMap<String, OwnedValue> = HashMap::new();
    insert_str(&mut meta, "id", &app.canonical_id);
    insert_str(&mut meta, "name", &app.display_name);
    insert_str(
        &mut meta,
        "description",
        &format_app_description(&app.summary, app.is_verified, app.installed_mask != 0, None),
    );
    let gicon = resolve_provider_icon(app.icon_local_path.as_deref());
    insert_str(&mut meta, "gicon", &gicon);
    meta
}

/// Format `SearchHit` results into `org.kde.krunner1.Match` wire tuples (`a(sssida{sv})`).
pub fn format_krunner_matches(hits: &[SearchHit], query: &str) -> Vec<KRunnerMatch> {
    let q_lc = query.trim().to_ascii_lowercase();
    let max_score = hits
        .iter()
        .map(|h| h.score)
        .fold(0.0_f64, f64::max)
        .max(1.0);

    hits.iter()
        .map(|hit| {
            let icon = resolve_provider_icon(hit.icon_local_path.as_deref());
            let is_exact = hit.display_name.eq_ignore_ascii_case(&q_lc)
                || hit.canonical_id.eq_ignore_ascii_case(&q_lc)
                || hit
                    .matched_binary
                    .as_deref()
                    .is_some_and(|b| b.eq_ignore_ascii_case(&q_lc));

            // KDE Plasma::QueryMatch::Type values:
            // 100 = ExactMatch, 70 = PossibleMatch, 50 = HelperMatch / InformationalMatch
            let match_type: i32 = if is_exact {
                100
            } else if hit.score >= max_score * 0.65 {
                70
            } else {
                50
            };

            let relevance = (hit.score / max_score).clamp(0.1, 1.0);
            let subtext = format_app_description(
                &hit.summary,
                hit.is_verified,
                hit.installed_mask != 0,
                hit.matched_binary.as_deref(),
            );
            let category = match hit.app_kind {
                AppKind::CliCurated | AppKind::CliTool | AppKind::Console => "Boreal CLI Tools",
                _ => "Boreal Software Store",
            };

            let mut props: HashMap<String, OwnedValue> = HashMap::new();
            insert_str(&mut props, "subtext", &subtext);
            insert_str(&mut props, "category", category);

            (
                hit.canonical_id.clone(),
                hit.display_name.clone(),
                icon,
                match_type,
                relevance,
                props,
            )
        })
        .collect()
}

/// Standard secondary KRunner actions returned by `org.kde.krunner1.Actions`.
pub fn krunner_default_actions() -> Vec<KRunnerAction> {
    vec![
        (
            "open".to_string(),
            "Open in Boreal".to_string(),
            APP_ID.to_string(),
        ),
        (
            "install".to_string(),
            "Install in Boreal".to_string(),
            "system-software-install".to_string(),
        ),
    ]
}

/// Human-readable one-line subtext shared by GNOME SearchProvider2 and KDE KRunner.
pub fn format_app_description(
    summary: &str,
    is_verified: bool,
    is_installed: bool,
    matched_binary: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(bin) = matched_binary.filter(|b| !b.trim().is_empty()) {
        parts.push(format!("CLI: {bin}"));
    }
    let clean_summary = summary.trim();
    if !clean_summary.is_empty() {
        parts.push(clean_summary.to_string());
    }
    if is_installed {
        parts.push("Installed".to_string());
    }
    if is_verified {
        parts.push("Verified".to_string());
    }
    parts.join(" · ")
}

fn resolve_provider_icon(local_path: Option<&str>) -> String {
    if let Some(p) = local_path.map(str::trim).filter(|s| !s.is_empty())
        && Path::new(p).is_file()
    {
        return p.to_string();
    }
    APP_ID.to_string()
}

fn insert_str(map: &mut HashMap<String, OwnedValue>, key: &str, val: &str) {
    if let Ok(ov) = Value::from(val).try_to_owned() {
        map.insert(key.to_string(), ov);
    }
}

fn percent_encode_uri_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn launch_boreal_gui(uri: &str) {
    let bin = if let Some(path_var) = std::env::var_os("PATH") {
        std::env::split_paths(&path_var)
            .map(|d| d.join("boreal-gui"))
            .find(|p| p.is_file())
            .unwrap_or_else(|| Path::new("/usr/bin/boreal-gui").to_path_buf())
    } else {
        Path::new("/usr/bin/boreal-gui").to_path_buf()
    };

    match std::process::Command::new(&bin)
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => debug!(bin = %bin.display(), %uri, "launched boreal-gui from search provider"),
        Err(err) => warn!(bin = %bin.display(), %uri, error = %err, "failed to launch boreal-gui"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::TrustTier;

    fn sample_hit(id: &str, name: &str, kind: AppKind, bin: Option<&str>, score: f64) -> SearchHit {
        SearchHit {
            app_id: 1,
            canonical_id: id.to_string(),
            app_kind: kind,
            display_name: name.to_string(),
            summary: format!("{name} fast tool"),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            is_foss: true,
            source_mask: 1,
            installed_mask: 1,
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            matched_binary: bin.map(str::to_string),
            categories: Vec::new(),
            score,
        }
    }

    #[test]
    fn gnome_result_meta_contains_required_search_provider2_keys() {
        let app = AppRecord {
            app_id: 7,
            canonical_id: "org.mozilla.firefox".to_string(),
            app_kind: AppKind::Desktop,
            display_name: "Firefox".to_string(),
            name_norm: "firefox".to_string(),
            name_en: "Firefox".to_string(),
            summary: "Fast, Private & Safe Web Browser".to_string(),
            summary_en: "Fast, Private & Safe Web Browser".to_string(),
            description_md: None,
            developer_name: Some("Mozilla".to_string()),
            homepage_url: None,
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("MPL-2.0".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("website".to_string()),
            verify_detail: Some("mozilla.org".to_string()),
            source_mask: 5,
            installed_mask: 4,
            has_update: false,
            has_security_update: false,
            icon_local_path: Some("/nonexistent/icon.png".to_string()),
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: Vec::new(),
            keywords: Vec::new(),
            oars_rating_json: None,
            popularity_score: 95.0,
            desktop_id: Some("org.mozilla.firefox.desktop".to_string()),
            aliases: Vec::new(),
            updated_at: 0,
        };

        let meta = build_gnome_result_meta(&app);
        assert_eq!(
            meta.get("id").and_then(|v| <&str>::try_from(v).ok()),
            Some("org.mozilla.firefox")
        );
        assert_eq!(
            meta.get("name").and_then(|v| <&str>::try_from(v).ok()),
            Some("Firefox")
        );
        // Nonexistent local icon cleanly falls back to APP_ID (`dev.boreal.Store`).
        assert_eq!(
            meta.get("gicon").and_then(|v| <&str>::try_from(v).ok()),
            Some(APP_ID)
        );
        let desc = meta
            .get("description")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap();
        assert!(desc.contains("Fast, Private & Safe Web Browser"));
        assert!(desc.contains("Installed"));
        assert!(desc.contains("Verified"));
    }

    #[test]
    fn krunner_match_formatting_scores_exact_cli_binary_as_type_100() {
        let hits = vec![
            sample_hit("ripgrep", "ripgrep", AppKind::CliCurated, Some("rg"), 220.0),
            sample_hit("org.gimp.GIMP", "GIMP", AppKind::Desktop, None, 110.0),
        ];

        let matches = format_krunner_matches(&hits, "rg");
        assert_eq!(matches.len(), 2);

        let (id0, text0, icon0, type0, rel0, props0) = &matches[0];
        assert_eq!(id0, "ripgrep");
        assert_eq!(text0, "ripgrep");
        assert_eq!(icon0, APP_ID);
        assert_eq!(*type0, 100);
        assert!((*rel0 - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            props0
                .get("category")
                .and_then(|v| <&str>::try_from(v).ok()),
            Some("Boreal CLI Tools")
        );
        let sub0 = props0
            .get("subtext")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap();
        assert!(sub0.contains("CLI: rg"));

        let (_, _, _, type1, rel1, props1) = &matches[1];
        assert_eq!(*type1, 50);
        assert!(*rel1 > 0.45 && *rel1 < 0.55);
        assert_eq!(
            props1
                .get("category")
                .and_then(|v| <&str>::try_from(v).ok()),
            Some("Boreal Software Store")
        );

        let actions = krunner_default_actions();
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].0, "open");
        assert_eq!(actions[1].0, "install");
    }

    #[test]
    fn percent_encoding_preserves_safe_app_ids_and_escapes_spaces() {
        assert_eq!(
            percent_encode_uri_segment("org.mozilla.firefox"),
            "org.mozilla.firefox"
        );
        assert_eq!(percent_encode_uri_segment("video editor"), "video%20editor");
    }
}
