// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! 4-Stage Hybrid Sub-10ms Search & Ranking Engine (Master Plan §10.3).
//!
//! 1. **Operator parser**: `bin:`, `rpm:`, `flatpak:`, `installed:`, `verified:`, `cat:`, `cve:`.
//! 2. **Stage 1 (Exact & Prefix B-Tree Seeks)**: `name_norm`, `bin_name_norm`, `pkg_name_norm`
//!    range scans (`>= q AND < q_hi`) resolving 1–2 char CLI binaries (`rg` -> `ripgrep`) in `<1 ms`.
//! 3. **Stage 2 (`fts_main` BM25)**: weighted `name(12), bin(10), pkg(8), summary(4), keywords(5), categories(3), desc(1)`.
//! 4. **Stage 3 (`fts_short_tri` Infix & 3-Gram Typo Rescue)**: conditional when `<40` hits & `len >= 3`
//!    (`ffmp` -> `ffmpeg`, `firfox` -> `firefox`).
//! 5. **Stage 4 (In-Memory Re-Rank)**: `nucleo-matcher` + `strsim::normalized_damerau_levenshtein`,
//!    exact/kind/trust/installed boosts, bounded `ln(1+pop)` tie-breaker, and `-devel`/`-debuginfo` penalty.

use crate::db::{CatalogDb, DbError, decode_pipe_list};
use crate::model::{
    AppKind, ConfinementTier, PermissionEntry, SearchFilters, SearchHit, SourceKind, TrustTier,
    WaylandFit, normalize_search_key, source_bits,
};
use crate::trust::{WaylandFitInput, classify_confinement, classify_wayland_fit};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rusqlite::{params, types::Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const STAGE1_LIMIT: i64 = 40;
const STAGE2_LIMIT: i64 = 150;
const STAGE3_LIMIT: i64 = 80;
const STAGE4_CANDIDATE_CAP: usize = 200;
const DEFAULT_RESULT_LIMIT: usize = 50;

/// Parsed search operators and free-text query terms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub free_text: String,
    pub free_norm: String,
    pub bin_term: Option<String>,
    pub rpm_term: Option<String>,
    pub flatpak_term: Option<String>,
    pub installed: Option<bool>,
    pub verified: Option<bool>,
    pub category: Option<String>,
    pub cve: Option<String>,
}

impl ParsedQuery {
    /// Parse a user search bar input into structured operators and free text.
    pub fn parse(raw: &str) -> Self {
        let mut parsed = Self::default();
        let mut free_tokens = Vec::new();

        for token in split_query_tokens(raw) {
            if let Some((op, val)) = token.split_once(':') {
                let op_lc = op.to_ascii_lowercase();
                let val_clean = val.trim_matches('"').trim();
                match op_lc.as_str() {
                    "bin" if !val_clean.is_empty() => {
                        parsed.bin_term = Some(normalize_search_key(val_clean));
                        continue;
                    }
                    "rpm" if !val_clean.is_empty() => {
                        parsed.rpm_term = Some(normalize_search_key(val_clean));
                        continue;
                    }
                    "flatpak" if !val_clean.is_empty() => {
                        parsed.flatpak_term = Some(normalize_search_key(val_clean));
                        continue;
                    }
                    "installed" => {
                        parsed.installed = Some(parse_bool_opt(val_clean, true));
                        continue;
                    }
                    "verified" => {
                        parsed.verified = Some(parse_bool_opt(val_clean, true));
                        continue;
                    }
                    "cat" | "category" if !val_clean.is_empty() => {
                        parsed.category = Some(val_clean.to_ascii_lowercase());
                        continue;
                    }
                    "cve" if !val_clean.is_empty() => {
                        parsed.cve = Some(val_clean.to_ascii_uppercase());
                        continue;
                    }
                    _ => {}
                }
            }
            free_tokens.push(token);
        }

        parsed.free_text = free_tokens.join(" ");
        parsed.free_norm = normalize_search_key(&parsed.free_text);
        parsed
    }

    pub fn has_any_operator(&self) -> bool {
        self.bin_term.is_some()
            || self.rpm_term.is_some()
            || self.flatpak_term.is_some()
            || self.installed.is_some()
            || self.verified.is_some()
            || self.category.is_some()
            || self.cve.is_some()
    }
}

/// Thread-safe reusable 4-stage hybrid search engine.
pub struct SearchEngine {
    matcher: Mutex<Matcher>,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchEngine {
    pub fn new() -> Self {
        Self {
            matcher: Mutex::new(Matcher::new(Config::DEFAULT)),
        }
    }

    /// Execute the 4-stage hybrid search pipeline against a read-only [`CatalogDb`].
    pub fn search(
        &self,
        db: &CatalogDb,
        raw_query: &str,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchHit>, DbError> {
        let parsed = ParsedQuery::parse(raw_query);
        let limit = if filters.limit == 0 {
            DEFAULT_RESULT_LIMIT
        } else {
            filters.limit
        };

        let mut candidates: HashMap<i64, CandidateSeed> = HashMap::new();

        // Operator-only / empty free-text fast paths (e.g., `cve:CVE-2026-0001`, `installed:yes`, `bin:rg`).
        if let Some(ref cve) = parsed.cve {
            self.recall_by_cve(db, cve, &mut candidates)?;
        }
        if let Some(ref bin_q) = parsed.bin_term {
            self.recall_binaries(db, bin_q, &mut candidates)?;
        }
        if let Some(ref rpm_q) = parsed.rpm_term {
            self.recall_packages_by_source(db, rpm_q, "rpm", &mut candidates)?;
        }
        if let Some(ref fp_q) = parsed.flatpak_term {
            self.recall_packages_by_source(db, fp_q, "flatpak", &mut candidates)?;
        }

        let has_operator_recall = parsed.cve.is_some()
            || parsed.bin_term.is_some()
            || parsed.rpm_term.is_some()
            || parsed.flatpak_term.is_some()
            || parsed.category.is_some();
        if !parsed.free_norm.is_empty() {
            // Stage 1: Exact & Prefix B-Tree Seeks (<0.6 ms)
            self.stage1_btree_seek(db, &parsed.free_norm, &mut candidates)?;

            // Stage 2: FTS5 BM25 Weighted Recall (<2.2 ms)
            if parsed.free_norm.chars().count() >= 2 {
                self.stage2_fts_main(db, &parsed.free_norm, &mut candidates)?;
            }

            // Stage 3: Conditional Trigram Infix & 3-Gram OR Typo Rescue (<2.0 ms).
            // Only when Stages 1-2 found little — running it over a healthy candidate
            // set just injects 3-gram-overlap noise that the relevance floor must
            // then clean up.
            if candidates.len() < 15 && parsed.free_norm.chars().count() >= 3 {
                self.stage3_trigram_rescue(db, &parsed.free_norm, &mut candidates)?;
            }
        } else if candidates.is_empty() || has_operator_recall {
            // Browse / filter-only query (empty query string with filters or operators like `verified:yes`).
            self.recall_browse(db, &parsed, filters, &mut candidates)?;
        }

        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        // Enforce strict CVE operator intersection if combined with free-text query.
        if let Some(ref cve) = parsed.cve {
            let mut cve_set = HashMap::new();
            self.recall_by_cve(db, cve, &mut cve_set)?;
            candidates.retain(|id, _| cve_set.contains_key(id));
        }
        if let Some(ref rpm_q) = parsed.rpm_term {
            let mut rpm_set = HashMap::new();
            self.recall_packages_by_source(db, rpm_q, "rpm", &mut rpm_set)?;
            candidates.retain(|id, _| rpm_set.contains_key(id));
        }
        if let Some(ref fp_q) = parsed.flatpak_term {
            let mut fp_set = HashMap::new();
            self.recall_packages_by_source(db, fp_q, "flatpak", &mut fp_set)?;
            candidates.retain(|id, _| fp_set.contains_key(id));
        }
        if let Some(ref bin_q) = parsed.bin_term {
            let mut bin_set = HashMap::new();
            self.recall_binaries(db, bin_q, &mut bin_set)?;
            candidates.retain(|id, _| bin_set.contains_key(id));
        }

        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        // Keep top <=200 candidates by preliminary stage score for Stage 4 hydration & re-rank.
        let mut ranked_ids: Vec<(i64, CandidateSeed)> = candidates.into_iter().collect();
        ranked_ids.sort_by(|a, b| {
            b.1.prelim_score
                .partial_cmp(&a.1.prelim_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        // Search queries rerank at most 200 prelim candidates (speed), but browse /
        // category queries must hydrate the full requested page set or large buckets
        // (988 games) silently lose most of their apps before ranking. Browse queries
        // with Stage 4-only filters (strict sandbox / Wayland fit) must hydrate every
        // SQL-matching candidate because rejected rows cannot be backfilled.
        let post_filtered_browse =
            parsed.free_norm.is_empty() && (filters.strict_sandbox_only || filters.wayland_only);
        let stage4_cap = if post_filtered_browse {
            usize::MAX
        } else if parsed.free_norm.is_empty() {
            limit.max(STAGE4_CANDIDATE_CAP)
        } else {
            STAGE4_CANDIDATE_CAP
        };
        ranked_ids.truncate(stage4_cap);

        // Stage 4: Batch hydrate metadata, apply SearchFilters, and re-rank via nucleo + strsim.
        let hydrated = self.hydrate_candidates(db, &ranked_ids, filters)?;
        let effective_query = if !parsed.free_norm.is_empty() {
            parsed.free_norm.as_str()
        } else if let Some(ref b) = parsed.bin_term {
            b.as_str()
        } else if let Some(ref r) = parsed.rpm_term {
            r.as_str()
        } else if let Some(ref f) = parsed.flatpak_term {
            f.as_str()
        } else {
            ""
        };

        let mut hits = self.stage4_rerank(hydrated, effective_query, &parsed, filters);
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.canonical_id.cmp(&b.canonical_id))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    fn stage1_btree_seek(
        &self,
        db: &CatalogDb,
        q: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let conn = db.connection();
        let hi = prefix_upper_bound(q);

        // 1a. Exact & prefix match on apps.name_norm
        if let Some(ref q_hi) = hi {
            let mut stmt = conn.prepare_cached(
                "SELECT app_id, name_norm FROM apps
                 WHERE name_norm >= ?1 AND name_norm < ?2
                 ORDER BY popularity_score DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![q, q_hi, STAGE1_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (app_id, name_norm) = row?;
                let bonus = if name_norm == q { 110.0 } else { 55.0 };
                merge_seed(out, app_id, bonus, None, 0.0);
            }
        }

        // 1b. Exact canonical_id lookup (case-insensitive)
        {
            let mut stmt = conn
                .prepare_cached("SELECT app_id FROM apps WHERE LOWER(canonical_id) = ?1 LIMIT 5")?;
            let rows = stmt.query_map(params![q], |r| r.get::<_, i64>(0))?;
            for row in rows {
                merge_seed(out, row?, 105.0, None, 0.0);
            }
        }

        // 1c. Exact & prefix match on binaries.bin_name_norm (resolves `rg`, `fd` in <0.5 ms!)
        self.recall_binaries(db, q, out)?;

        // 1d. Exact & prefix match on packages.pkg_name_norm
        if let Some(ref q_hi) = hi {
            let mut stmt = conn.prepare_cached(
                "SELECT app_id, pkg_name_norm FROM packages
                 WHERE pkg_name_norm >= ?1 AND pkg_name_norm < ?2
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![q, q_hi, STAGE1_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (app_id, pkg_norm) = row?;
                let bonus = if pkg_norm == q { 85.0 } else { 42.0 };
                merge_seed(out, app_id, bonus, None, 0.0);
            }
        }

        Ok(())
    }

    fn recall_binaries(
        &self,
        db: &CatalogDb,
        q: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let Some(q_hi) = prefix_upper_bound(q) else {
            return Ok(());
        };
        let mut stmt = db.connection().prepare_cached(
            "SELECT app_id, bin_name, bin_name_norm, is_primary FROM binaries
             WHERE bin_name_norm >= ?1 AND bin_name_norm < ?2
             ORDER BY is_primary DESC, bin_name_norm ASC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![q, q_hi, STAGE1_LIMIT], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
            ))
        })?;
        for row in rows {
            let (app_id, bin_name, bin_norm, is_primary) = row?;
            let mut bonus = if bin_norm == q { 95.0 } else { 48.0 };
            if is_primary {
                bonus += 6.0;
            }
            merge_seed(out, app_id, bonus, Some(bin_name), 0.0);
        }
        Ok(())
    }

    fn recall_packages_by_source(
        &self,
        db: &CatalogDb,
        q: &str,
        source_kind: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let Some(q_hi) = prefix_upper_bound(q) else {
            return Ok(());
        };
        let mut stmt = db.connection().prepare_cached(
            "SELECT app_id, pkg_name_norm FROM packages
             WHERE source_kind = ?1 AND pkg_name_norm >= ?2 AND pkg_name_norm < ?3
             LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![source_kind, q, q_hi, STAGE1_LIMIT], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (app_id, pkg_norm) = row?;
            let bonus = if pkg_norm == q { 90.0 } else { 45.0 };
            merge_seed(out, app_id, bonus, None, 0.0);
        }

        // Also allow substring match for flatpak reverse-DNS IDs (e.g. `flatpak:firefox` -> `org.mozilla.firefox`)
        if source_kind == "flatpak" {
            let like_pat = format!("%{q}%");
            let mut stmt2 = db.connection().prepare_cached(
                "SELECT app_id, pkg_name_norm FROM packages
                 WHERE source_kind = 'flatpak' AND pkg_name_norm LIKE ?1
                 LIMIT ?2",
            )?;
            let rows2 = stmt2.query_map(params![like_pat, STAGE1_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows2 {
                let (app_id, pkg_norm) = row?;
                let bonus = if pkg_norm == q { 90.0 } else { 40.0 };
                merge_seed(out, app_id, bonus, None, 0.0);
            }
        }
        Ok(())
    }

    fn recall_by_cve(
        &self,
        db: &CatalogDb,
        cve: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let pat = format!("%\"{cve}\"%");
        let mut stmt = db.connection().prepare_cached(
            "SELECT DISTINCT p.app_id
             FROM advisories a
             JOIN advisory_packages ap ON ap.advisory_id = a.advisory_id
             JOIN packages p ON p.pkg_name = ap.pkg_name
             WHERE UPPER(a.cve_ids_json) LIKE ?1
             LIMIT 100",
        )?;
        let rows = stmt.query_map(params![pat], |r| r.get::<_, i64>(0))?;
        for row in rows {
            merge_seed(out, row?, 70.0, None, 0.0);
        }
        Ok(())
    }

    fn recall_browse(
        &self,
        db: &CatalogDb,
        parsed: &ParsedQuery,
        filters: &SearchFilters,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let mut sql = String::from("SELECT app_id, popularity_score FROM apps WHERE 1=1");
        let mut params_vec: Vec<Value> = Vec::new();

        if filters.installed_only || parsed.installed == Some(true) {
            sql.push_str(" AND installed_mask != 0");
        } else if parsed.installed == Some(false) {
            sql.push_str(" AND installed_mask = 0");
        }
        if filters.verified_only || parsed.verified == Some(true) {
            sql.push_str(" AND is_verified = 1");
        } else if parsed.verified == Some(false) {
            sql.push_str(" AND is_verified = 0");
        }
        if filters.foss_only {
            sql.push_str(" AND is_foss = 1");
        }
        if filters.cli_only {
            sql.push_str(" AND app_kind IN ('console','cli_curated','cli_tool')");
        } else if !filters.include_libraries {
            sql.push_str(" AND app_kind NOT IN ('library','runtime')");
        }
        if let Some(cat) = parsed.category.as_deref().or(filters.category.as_deref()) {
            // Bucket ids ("games") expand to their raw AppStream categories so browse
            // recall matches the same taxonomy the GUI tiles use.
            if let Some(bucket) = bucket_for_category(cat) {
                if !filters.cli_only {
                    sql.push_str(" AND app_kind NOT IN ('console','cli_curated','cli_tool')");
                }
                let likes: Vec<String> = bucket
                    .raw_categories
                    .iter()
                    .map(|raw| format!("%|{}|%", raw.to_ascii_lowercase()))
                    .collect();
                let clause = likes
                    .iter()
                    .map(|_| "LOWER(categories_pipe) LIKE ?")
                    .collect::<Vec<_>>()
                    .join(" OR ");
                sql.push_str(&format!(" AND ({clause})"));
                for like in likes {
                    params_vec.push(Value::Text(like));
                }
            } else {
                sql.push_str(" AND LOWER(categories_pipe) LIKE ?");
                params_vec.push(Value::Text(format!("%|{}|%", cat.to_ascii_lowercase())));
            }
        }
        if let Some(raw_source) = filters.source_origin.as_deref() {
            // Apply the source filter before LIMIT so a browse query does not truncate
            // to popular apps from other sources and lose its whole page in Stage 4.
            let source_filter = parse_source_filter(raw_source);
            append_source_filter_sql(&mut sql, &mut params_vec, &source_filter);
        }
        if filters.zero_anti_features {
            // Exclude anti-featured apps before LIMIT; Stage 4 still re-checks.
            sql.push_str(
                " AND NOT EXISTS (SELECT 1 FROM app_anti_features af \
                 WHERE af.app_id = apps.app_id)",
            );
        }
        // Browse recall must cover the whole requested page set; a hard 200 cap here
        // silently hid most of a category (e.g. 970 games) behind the tile count.
        let recall_limit = if filters.limit == 0 {
            DEFAULT_RESULT_LIMIT
        } else {
            filters.limit
        };
        if filters.strict_sandbox_only || filters.wayland_only {
            // Confinement / Wayland classification happens in Stage 4 over hydrated
            // permissions, so a SQL LIMIT could discard every matching row before the
            // filter runs. Recall all SQL-matching apps and let Stage 4 filter and rank.
            sql.push_str(" ORDER BY popularity_score DESC, app_id ASC");
        } else {
            sql.push_str(&format!(
                " ORDER BY popularity_score DESC, app_id ASC LIMIT {}",
                recall_limit.max(1)
            ));
        }

        let mut stmt = db.connection().prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_vec), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
        })?;
        for row in rows {
            let (app_id, pop) = row?;
            merge_seed(out, app_id, (1.0 + pop.max(0.0)).ln() * 5.0, None, 0.0);
        }
        Ok(())
    }

    fn stage2_fts_main(
        &self,
        db: &CatalogDb,
        q: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let Some(fts_query) = build_fts_main_query(q, true) else {
            return Ok(());
        };
        let mut run_fts = |match_expr: &str| -> Result<usize, DbError> {
            let mut stmt = db.connection().prepare_cached(
                "SELECT rowid, bm25(fts_main, 12.0, 10.0, 8.0, 4.0, 5.0, 3.0, 1.0) AS rank
                 FROM fts_main
                 WHERE fts_main MATCH ?1
                 ORDER BY rank ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![match_expr, STAGE2_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })?;
            let mut count = 0usize;
            for row in rows {
                let (app_id, rank) = row?;
                // SQLite bm25 returns negative values (more negative = stronger match).
                let pos_bm25 = (-rank).clamp(0.0, 50.0);
                merge_seed(out, app_id, pos_bm25 * 1.4, None, pos_bm25);
                count += 1;
            }
            Ok(count)
        };

        let hits = run_fts(&fts_query)?;
        // Multi-token fallback to OR if strict AND yields fewer than 10 matches.
        if hits < 10
            && q.contains(' ')
            && let Some(or_query) = build_fts_main_query(q, false)
        {
            let _ = run_fts(&or_query)?;
        }
        Ok(())
    }

    fn stage3_trigram_rescue(
        &self,
        db: &CatalogDb,
        q: &str,
        out: &mut HashMap<i64, CandidateSeed>,
    ) -> Result<(), DbError> {
        let conn = db.connection();

        // Pass 3a: Exact infix substring rescue via fts_short_tri (`ffmp` -> `ffmpeg`).
        if let Some(infix_expr) = build_trigram_infix_query(q) {
            let mut stmt = conn.prepare_cached(
                "SELECT rowid, bm25(fts_short_tri) AS rank
                 FROM fts_short_tri
                 WHERE fts_short_tri MATCH ?1
                 ORDER BY rank ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![infix_expr, STAGE3_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })?;
            for row in rows {
                let (app_id, rank) = row?;
                let score = 26.0 + (-rank).clamp(0.0, 20.0);
                merge_seed(out, app_id, score, None, 0.0);
            }
        }

        // Pass 3b: Overlapping 3-gram OR typo rescue (`firfox` -> `firefox`) when < 15 hits.
        if out.len() < 15
            && let Some(or_trigrams) = build_trigram_typo_query(q)
        {
            let mut stmt = conn.prepare_cached(
                "SELECT rowid, bm25(fts_short_tri) AS rank
                 FROM fts_short_tri
                 WHERE fts_short_tri MATCH ?1
                 ORDER BY rank ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![or_trigrams, STAGE3_LIMIT], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })?;
            for row in rows {
                let (app_id, rank) = row?;
                let score = 12.0 + (-rank).clamp(0.0, 15.0);
                merge_seed(out, app_id, score, None, 0.0);
            }
        }

        Ok(())
    }

    fn hydrate_candidates(
        &self,
        db: &CatalogDb,
        ranked_ids: &[(i64, CandidateSeed)],
        filters: &SearchFilters,
    ) -> Result<Vec<HydratedCandidate>, DbError> {
        let conn = db.connection();
        let ids: Vec<i64> = ranked_ids.iter().map(|(id, _)| *id).collect();
        let seed_map: HashMap<i64, &CandidateSeed> =
            ranked_ids.iter().map(|(id, s)| (*id, s)).collect();

        let placeholders = vec!["?"; ids.len()].join(",");
        let id_values: Vec<Value> = ids.iter().copied().map(Value::Integer).collect();

        // 1. Hydrate core apps rows
        let app_sql = format!(
            "SELECT app_id, canonical_id, app_kind, display_name, name_norm, summary,
                    trust_tier, is_verified, is_foss, source_mask, installed_mask,
                    has_update, has_security_update, icon_local_path, icon_remote_url,
                    accent_color_hex, categories_pipe, popularity_score
             FROM apps WHERE app_id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&app_sql)?;
        let mut by_id: HashMap<i64, HydratedCandidate> = HashMap::with_capacity(ids.len());
        let rows = stmt.query_map(rusqlite::params_from_iter(id_values.clone()), |r| {
            let app_id: i64 = r.get(0)?;
            let kind_s: String = r.get(2)?;
            let cat_pipe: String = r.get(16)?;
            let seed = seed_map[&app_id];
            Ok(HydratedCandidate {
                app_id,
                canonical_id: r.get(1)?,
                app_kind: AppKind::parse_str(&kind_s),
                display_name: r.get(3)?,
                name_norm: r.get(4)?,
                summary: r.get(5)?,
                trust_tier: TrustTier::from_i64(r.get(6)?),
                is_verified: r.get::<_, i64>(7)? != 0,
                is_foss: r.get::<_, i64>(8)? != 0,
                source_mask: r.get(9)?,
                installed_mask: r.get(10)?,
                has_update: r.get::<_, i64>(11)? != 0,
                has_security_update: r.get::<_, i64>(12)? != 0,
                icon_local_path: r.get(13)?,
                icon_remote_url: r.get(14)?,
                accent_color_hex: r.get(15)?,
                categories: decode_pipe_list(&cat_pipe),
                popularity_score: r.get(17)?,
                matched_binary: seed.matched_binary.clone(),
                bm25_score: seed.bm25_score,
                binaries: Vec::new(),
                pkg_names: Vec::new(),
                origins: HashSet::new(),
                source_kinds: HashSet::new(),
                permissions: Vec::new(),
                anti_feature_count: 0,
            })
        })?;
        for r in rows {
            let c = r?;
            by_id.insert(c.app_id, c);
        }

        // 2. Batch hydrate binaries
        let bin_sql = format!(
            "SELECT app_id, bin_name, bin_name_norm FROM binaries
             WHERE app_id IN ({placeholders})
             ORDER BY is_primary DESC, bin_name ASC"
        );
        let mut bstmt = conn.prepare(&bin_sql)?;
        let brows = bstmt.query_map(rusqlite::params_from_iter(id_values.clone()), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in brows {
            let (app_id, bin_name, bin_norm) = row?;
            if let Some(c) = by_id.get_mut(&app_id) {
                c.binaries.push((bin_name, bin_norm));
            }
        }

        // 3. Batch hydrate packages (pkg_name_norm, origin, source_kind)
        let pkg_sql = format!(
            "SELECT app_id, pkg_name_norm, origin, source_kind FROM packages
             WHERE app_id IN ({placeholders})"
        );
        let mut pstmt = conn.prepare(&pkg_sql)?;
        let prows = pstmt.query_map(rusqlite::params_from_iter(id_values.clone()), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in prows {
            let (app_id, pkg_norm, origin, sk) = row?;
            if let Some(c) = by_id.get_mut(&app_id) {
                c.pkg_names.push(pkg_norm);
                c.origins.insert(origin.to_ascii_lowercase());
                c.source_kinds.insert(SourceKind::parse_str(&sk));
            }
        }

        // 4. Conditional hydration of permissions & anti-features ONLY when filters need them
        if filters.strict_sandbox_only || filters.wayland_only {
            let perm_sql = format!(
                "SELECT app_id, perm_category, perm_target, access_mode, risk_tier, is_overridden, source
                 FROM app_permissions WHERE app_id IN ({placeholders})"
            );
            let mut perm_stmt = conn.prepare(&perm_sql)?;
            let perm_rows =
                perm_stmt.query_map(rusqlite::params_from_iter(id_values.clone()), |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        PermissionEntry {
                            perm_category: r.get(1)?,
                            perm_target: r.get(2)?,
                            access_mode: r.get(3)?,
                            risk_tier: r.get(4)?,
                            is_overridden: r.get::<_, i64>(5)? != 0,
                            source: r.get(6)?,
                        },
                    ))
                })?;
            for row in perm_rows {
                let (app_id, perm) = row?;
                if let Some(c) = by_id.get_mut(&app_id) {
                    c.permissions.push(perm);
                }
            }
        }

        if filters.zero_anti_features {
            let af_sql = format!(
                "SELECT app_id, COUNT(*) FROM app_anti_features
                 WHERE app_id IN ({placeholders}) GROUP BY app_id"
            );
            let mut af_stmt = conn.prepare(&af_sql)?;
            let af_rows = af_stmt.query_map(rusqlite::params_from_iter(id_values), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in af_rows {
                let (app_id, cnt) = row?;
                if let Some(c) = by_id.get_mut(&app_id) {
                    c.anti_feature_count = cnt;
                }
            }
        }

        Ok(by_id.into_values().collect())
    }

    fn stage4_rerank(
        &self,
        candidates: Vec<HydratedCandidate>,
        q: &str,
        parsed: &ParsedQuery,
        filters: &SearchFilters,
    ) -> Vec<SearchHit> {
        let query_mentions_lib = q.starts_with("lib") || q.contains("-devel");
        let query_mentions_noise = q.contains("-devel")
            || q.contains("-debuginfo")
            || q.contains("-doc")
            || q.contains("-static");

        let mut matcher = self
            .matcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut needle_buf = Vec::new();
        let needle_u32 = Utf32Str::new(q, &mut needle_buf);
        let mut hay_buf = Vec::new();

        let source_filter = filters.source_origin.as_deref().map(parse_source_filter);
        let mut hits = Vec::with_capacity(candidates.len());

        for c in candidates {
            if !passes_filters(
                &c,
                parsed,
                filters,
                query_mentions_lib,
                source_filter.as_ref(),
            ) {
                continue;
            }

            let mut score = 0.0_f64;
            let mut matched_binary = c.matched_binary.clone();

            if !q.is_empty() {
                // Exact & prefix boosts
                if c.name_norm == q {
                    score += 110.0;
                } else if c.name_norm.starts_with(q) {
                    score += 48.0;
                }

                if c.canonical_id.eq_ignore_ascii_case(q) {
                    score += 100.0;
                }

                let mut best_bin_exact = 0.0_f64;
                for (bin_raw, bin_norm) in &c.binaries {
                    if bin_norm == q {
                        best_bin_exact = best_bin_exact.max(95.0);
                        matched_binary = Some(bin_raw.clone());
                    } else if bin_norm.starts_with(q) && best_bin_exact < 42.0 {
                        best_bin_exact = 42.0;
                        if matched_binary.is_none() {
                            matched_binary = Some(bin_raw.clone());
                        }
                    }
                }
                score += best_bin_exact;

                let mut best_pkg_exact = 0.0_f64;
                for pkg_norm in &c.pkg_names {
                    if pkg_norm == q {
                        best_pkg_exact = best_pkg_exact.max(85.0);
                    } else if pkg_norm.starts_with(q) {
                        best_pkg_exact = best_pkg_exact.max(36.0);
                    }
                }
                score += best_pkg_exact;

                // Nucleo fuzzy matching over name/binaries/packages. A bare subsequence hit
                // (every query char appearing in order somewhere) is far too weak on its own —
                // e.g. "antigravity" subsequence-matches "ATLANTIK" — so the fuzzy bonus is
                // gated on a meaningful similarity ratio, and summary-only matches never count
                // as relevance evidence.
                let q_len = q.chars().count().max(1) as f64;
                let mut best_fuzzy = 0u16;
                let mut best_target_len = 0usize;
                for target in std::iter::once(c.name_norm.as_str())
                    .chain(c.binaries.iter().map(|(_, b)| b.as_str()))
                    .chain(c.pkg_names.iter().map(String::as_str))
                {
                    hay_buf.clear();
                    let hay = Utf32Str::new(target, &mut hay_buf);
                    if let Some(s) = matcher.fuzzy_match(hay, needle_u32)
                        && s > best_fuzzy
                    {
                        best_fuzzy = s;
                        best_target_len = target.chars().count();
                    }
                }
                let fuzzy_is_strong = best_fuzzy > 0
                    && (f64::from(best_fuzzy) / q_len.max(best_target_len as f64))
                        >= fuzzy_strength_threshold(q_len);
                if fuzzy_is_strong {
                    score += (f64::from(best_fuzzy) * 0.14).min(55.0);
                }

                // Damerau-Levenshtein similarity for crisp typo rescue (`firfox` -> `firefox`).
                // The bonus threshold scales with query length: short queries need a near-exact
                // match, long queries carry more signal but must still clear 0.6.
                let mut best_sim = strsim::normalized_damerau_levenshtein(q, &c.name_norm);
                for (_, bin_norm) in &c.binaries {
                    let sim = strsim::normalized_damerau_levenshtein(q, bin_norm);
                    if sim > best_sim {
                        best_sim = sim;
                    }
                }
                for pkg_norm in &c.pkg_names {
                    let sim = strsim::normalized_damerau_levenshtein(q, pkg_norm);
                    if sim > best_sim {
                        best_sim = sim;
                    }
                }
                let sim_threshold = similarity_threshold(q_len);
                if best_sim >= sim_threshold {
                    score += best_sim * 65.0;
                }

                // Relevance floor: with a free-text query, a candidate needs real evidence.
                // Whole-query name evidence covers single-token searches; multi-token
                // queries ("web browser") legitimately match via category/summary tokens,
                // so tokens are scored individually against name, categories and summary.
                // Trigram-only junk (the "games appear for AntiGravity" plateau) has no
                // token evidence on any field and is dropped.
                let token_evidence = q.split_whitespace().any(|tok| {
                    tok.len() >= 3
                        && (c.name_norm.contains(tok)
                            || c.categories.iter().any(|cat| cat.eq_ignore_ascii_case(tok))
                            || c.summary
                                .to_ascii_lowercase()
                                .split(|ch: char| !ch.is_alphanumeric())
                                .any(|w| w == tok))
                });
                let has_name_evidence = c.name_norm == q
                    || c.name_norm.starts_with(q)
                    || c.canonical_id.eq_ignore_ascii_case(q)
                    || best_bin_exact > 0.0
                    || best_pkg_exact > 0.0
                    || fuzzy_is_strong
                    || best_sim >= sim_threshold
                    || c.name_norm.contains(q)
                    || token_evidence;
                if !has_name_evidence {
                    continue;
                }

                // Stage 2 BM25 contribution
                score += (c.bm25_score * 1.4).min(45.0);
            }

            // AppKind boost
            score += match c.app_kind {
                AppKind::Desktop => 24.0,
                AppKind::CliCurated => 20.0,
                AppKind::Console => 16.0,
                AppKind::CliTool => 8.0,
                AppKind::Addon
                | AppKind::Font
                | AppKind::Inputmethod
                | AppKind::ShellExtension
                | AppKind::MetaGroup => 0.0,
                AppKind::Runtime => -25.0,
                AppKind::Library => {
                    if query_mentions_lib {
                        0.0
                    } else {
                        -45.0
                    }
                }
            };

            // TrustTier boost
            score += match c.trust_tier {
                TrustTier::Tier1OfficialOrVerifiedFoss => 12.0,
                TrustTier::Tier2VerifiedUpstreamBinary => 7.0,
                TrustTier::Tier3CommunityPackaged => 3.0,
                TrustTier::Tier4UnreviewedThirdParty => -6.0,
                TrustTier::Tier5UnverifiedLocal => -12.0,
            };

            // Installed affinity boost
            if c.installed_mask != 0 {
                score += 10.0;
            }

            // Bounded popularity tie-breaker
            score += (1.0 + c.popularity_score.max(0.0)).ln().min(10.0) * 2.0;

            // -devel / -debuginfo / -doc / -static noise penalty
            if !query_mentions_noise && is_noise_package(&c.name_norm, &c.pkg_names) {
                score -= 32.0;
            }

            // Category browse ranking: prefer primary-genre apps over multi-category
            // spammers (apps tagging 10-25+ categories) and secondary Emulator/VM tools.
            if q.is_empty()
                && let Some(cat) = parsed.category.as_deref().or(filters.category.as_deref())
            {
                if c.categories.len() > 6 {
                    score -= ((c.categories.len() - 6) as f64 * 6.0).min(64.0);
                }
                if let Some(bucket) = bucket_for_category(cat) {
                    let first_matches = c.categories.first().is_some_and(|first| {
                        bucket
                            .raw_categories
                            .iter()
                            .any(|raw| raw.eq_ignore_ascii_case(first))
                    });
                    if first_matches {
                        score += 18.0;
                    }
                    let primary_tag = bucket.raw_categories[0];
                    if c.categories
                        .iter()
                        .any(|tag| tag.eq_ignore_ascii_case(primary_tag))
                    {
                        score += 14.0;
                    } else if bucket.id == "games" {
                        score -= 36.0;
                    }
                }
            }

            hits.push(SearchHit {
                app_id: c.app_id,
                canonical_id: c.canonical_id,
                app_kind: c.app_kind,
                display_name: c.display_name,
                summary: c.summary,
                trust_tier: c.trust_tier,
                is_verified: c.is_verified,
                is_foss: c.is_foss,
                source_mask: c.source_mask,
                installed_mask: c.installed_mask,
                has_update: c.has_update,
                has_security_update: c.has_security_update,
                icon_local_path: c.icon_local_path,
                icon_remote_url: c.icon_remote_url,
                accent_color_hex: c.accent_color_hex,
                matched_binary,
                categories: c.categories.clone(),
                score,
            });
        }

        hits
    }
}

#[derive(Debug, Clone)]
struct CandidateSeed {
    prelim_score: f64,
    bm25_score: f64,
    matched_binary: Option<String>,
}

struct HydratedCandidate {
    app_id: i64,
    canonical_id: String,
    app_kind: AppKind,
    display_name: String,
    name_norm: String,
    summary: String,
    trust_tier: TrustTier,
    is_verified: bool,
    is_foss: bool,
    source_mask: i64,
    installed_mask: i64,
    has_update: bool,
    has_security_update: bool,
    icon_local_path: Option<String>,
    icon_remote_url: Option<String>,
    accent_color_hex: Option<String>,
    categories: Vec<String>,
    popularity_score: f64,
    matched_binary: Option<String>,
    bm25_score: f64,
    binaries: Vec<(String, String)>,
    pkg_names: Vec<String>,
    origins: HashSet<String>,
    source_kinds: HashSet<SourceKind>,
    permissions: Vec<PermissionEntry>,
    anti_feature_count: i64,
}

/// Resolved `--source` filter.
///
/// Accepts both the SOURCES column display labels (backed by `apps.source_mask`)
/// and raw package origins, keeping the two vocabularies in sync.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceFilter {
    /// Exact SOURCES tag backed by a `source_mask` bit. Labels that are also raw
    /// origins (`flathub`, `brew`/`homebrew`) additionally match those origins.
    Mask {
        mask: i64,
        origin_aliases: &'static [&'static str],
    },
    /// Generic RPM-backed apps across RPM, rpm-ostree, and bootc sources.
    KindRpm,
    /// Raw package origin name, matched case-insensitively.
    Origin(String),
}

fn normalize_source_key(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split(|c: char| c.is_whitespace() || c == '_')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn parse_source_filter(raw: &str) -> SourceFilter {
    let key = normalize_source_key(raw);
    match key.as_str() {
        "flathub" => SourceFilter::Mask {
            mask: source_bits::FLATPAK_FLATHUB,
            origin_aliases: &["flathub"],
        },
        "fedora-oci" | "fedora-flatpak" => SourceFilter::Mask {
            mask: source_bits::FLATPAK_FEDORA_OCI,
            origin_aliases: &[],
        },
        // `flatpak` is the FLATPAK_OTHER display tag, not "any Flatpak": Flathub
        // and Fedora OCI have their own `flathub` and `fedora-oci` tags.
        "flatpak" | "flatpak-other" => SourceFilter::Mask {
            mask: source_bits::FLATPAK_OTHER,
            origin_aliases: &[],
        },
        "fedora-rpm" => SourceFilter::Mask {
            mask: source_bits::RPM_FEDORA,
            origin_aliases: &[],
        },
        "3p-rpm" | "third-party-rpm" => SourceFilter::Mask {
            mask: source_bits::RPM_THIRDPARTY,
            origin_aliases: &[],
        },
        "brew" | "homebrew" => SourceFilter::Mask {
            mask: source_bits::HOMEBREW,
            origin_aliases: &["homebrew", "brew"],
        },
        "distrobox" => SourceFilter::Mask {
            mask: source_bits::DISTROBOX,
            origin_aliases: &[],
        },
        "appimage" => SourceFilter::Mask {
            mask: source_bits::APPIMAGE,
            origin_aliases: &[],
        },
        "rpm" => SourceFilter::KindRpm,
        _ => SourceFilter::Origin(raw.trim().to_ascii_lowercase()),
    }
}

fn append_source_filter_sql(sql: &mut String, params: &mut Vec<Value>, filter: &SourceFilter) {
    match filter {
        SourceFilter::Mask {
            mask,
            origin_aliases,
        } => {
            sql.push_str(" AND ((apps.source_mask & ?) != 0");
            params.push(Value::Integer(*mask));
            for alias in *origin_aliases {
                sql.push_str(
                    " OR EXISTS (SELECT 1 FROM packages p \
                     WHERE p.app_id = apps.app_id AND LOWER(p.origin) = ?)",
                );
                params.push(Value::Text((*alias).to_string()));
            }
            sql.push(')');
        }
        SourceFilter::KindRpm => {
            sql.push_str(
                " AND ((apps.source_mask & ?) != 0 OR EXISTS (SELECT 1 FROM packages p \
                 WHERE p.app_id = apps.app_id AND p.source_kind IN ('rpm','rpm_ostree','bootc')))",
            );
            params.push(Value::Integer(
                source_bits::RPM_FEDORA | source_bits::RPM_THIRDPARTY,
            ));
        }
        SourceFilter::Origin(origin) => {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM packages p \
                 WHERE p.app_id = apps.app_id AND LOWER(p.origin) = ?)",
            );
            params.push(Value::Text(origin.clone()));
        }
    }
}

fn source_filter_matches(c: &HydratedCandidate, filter: &SourceFilter) -> bool {
    match filter {
        SourceFilter::Mask {
            mask,
            origin_aliases,
        } => {
            (c.source_mask & *mask) != 0
                || origin_aliases
                    .iter()
                    .any(|origin| c.origins.contains(*origin))
        }
        SourceFilter::KindRpm => {
            (c.source_mask & (source_bits::RPM_FEDORA | source_bits::RPM_THIRDPARTY)) != 0
                || c.source_kinds.iter().any(|kind| {
                    matches!(
                        kind,
                        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
                    )
                })
        }
        SourceFilter::Origin(origin) => c.origins.contains(origin),
    }
}

fn passes_filters(
    c: &HydratedCandidate,
    parsed: &ParsedQuery,
    filters: &SearchFilters,
    query_mentions_lib: bool,
    source_filter: Option<&SourceFilter>,
) -> bool {
    if (filters.verified_only || parsed.verified == Some(true)) && !c.is_verified {
        return false;
    }
    if parsed.verified == Some(false) && c.is_verified {
        return false;
    }
    if (filters.installed_only || parsed.installed == Some(true)) && c.installed_mask == 0 {
        return false;
    }
    if parsed.installed == Some(false) && c.installed_mask != 0 {
        return false;
    }
    if filters.foss_only && !c.is_foss {
        return false;
    }
    if filters.cli_only
        && !matches!(
            c.app_kind,
            AppKind::Console | AppKind::CliCurated | AppKind::CliTool
        )
    {
        return false;
    }
    if !filters.include_libraries
        && !query_mentions_lib
        && matches!(c.app_kind, AppKind::Library | AppKind::Runtime)
    {
        return false;
    }
    if filters.zero_anti_features && c.anti_feature_count > 0 {
        return false;
    }
    if let Some(source_filter) = source_filter
        && !source_filter_matches(c, source_filter)
    {
        return false;
    }
    if let Some(cat) = parsed.category.as_deref().or(filters.category.as_deref()) {
        let cat_lc = cat.to_ascii_lowercase();
        if !app_matches_category(&c.categories, c.app_kind, &cat_lc) {
            return false;
        }
    }
    if filters.strict_sandbox_only {
        if !c.source_kinds.contains(&SourceKind::Flatpak) {
            return false;
        }
        let fp_perms: Vec<PermissionEntry> = c
            .permissions
            .iter()
            .filter(|p| p.source != "rpm_unsandboxed")
            .cloned()
            .collect();
        let (conf, _) = classify_confinement(SourceKind::Flatpak, &fp_perms, &[]);
        if conf != ConfinementTier::StrictSandbox {
            return false;
        }
    }
    if filters.wayland_only {
        let fit = classify_wayland_fit(&WaylandFitInput {
            app_kind: Some(c.app_kind),
            static_perms: &c.permissions,
            ..Default::default()
        });
        if fit != WaylandFit::WaylandNative {
            return false;
        }
    }

    true
}

/// Damerau similarity required before a typo/infix candidate counts as relevant.
/// Short queries carry little signal, so they demand a near-exact match; long queries
/// clear a slightly lower bar (more characters = more evidence per edit).
fn similarity_threshold(q_len: f64) -> f64 {
    if q_len <= 4.0 {
        0.7
    } else if q_len <= 8.0 {
        0.65
    } else {
        0.6
    }
}

/// Nucleo fuzzy score ratio (score / max(query, target) length) required for the fuzzy
/// bonus and for fuzzy-only relevance evidence. A pure subsequence match deep inside an
/// unrelated name scores far below this.
fn fuzzy_strength_threshold(q_len: f64) -> f64 {
    if q_len <= 4.0 { 0.6 } else { 0.5 }
}

/// One user-facing browse bucket: a friendly label over one or more raw AppStream
/// categories. `id` is stable for UI state/persistence and is also the icon suffix
/// (`boreal-cat-<id>-symbolic`).
#[derive(Debug, Clone)]
pub struct CategoryBucket {
    pub id: &'static str,
    pub label: &'static str,
    pub raw_categories: &'static [&'static str],
}

/// Curated browse taxonomy over raw AppStream categories, ordered for display.
pub const CATEGORY_BUCKETS: &[CategoryBucket] = &[
    CategoryBucket {
        id: "games",
        label: "Games",
        raw_categories: &[
            "Game",
            "ArcadeGame",
            "ActionGame",
            "AdventureGame",
            "BoardGame",
            "BlocksGame",
            "CardGame",
            "StrategyGame",
            "Simulation",
            "SportsGame",
            "RolePlaying",
            "Shooter",
            "KidsGame",
            "LogicGame",
            "Emulator",
        ],
    },
    CategoryBucket {
        id: "development",
        label: "Development",
        raw_categories: &["Development", "IDE", "Database", "Engineering"],
    },
    CategoryBucket {
        id: "graphics",
        label: "Graphics & Photography",
        raw_categories: &[
            "Graphics",
            "2DGraphics",
            "3DGraphics",
            "RasterGraphics",
            "VectorGraphics",
            "Photography",
            "Viewer",
            "Scanning",
        ],
    },
    CategoryBucket {
        id: "audio-video",
        label: "Audio & Video",
        raw_categories: &[
            "AudioVideo",
            "Audio",
            "Video",
            "Player",
            "Music",
            "Midi",
            "Recorder",
            "AudioVideoEditing",
            "TV",
        ],
    },
    CategoryBucket {
        id: "office",
        label: "Office & Productivity",
        raw_categories: &[
            "Office",
            "WordProcessor",
            "TextEditor",
            "TextTools",
            "Finance",
            "Calculator",
            "Calendar",
            "ProjectManagement",
        ],
    },
    CategoryBucket {
        id: "network",
        label: "Internet & Network",
        raw_categories: &[
            "Network",
            "WebBrowser",
            "InstantMessaging",
            "Chat",
            "Email",
            "FileTransfer",
            "P2P",
            "Feed",
            "RemoteAccess",
            "HamRadio",
        ],
    },
    CategoryBucket {
        id: "education",
        label: "Education",
        raw_categories: &["Education", "Math", "Chemistry", "Physics", "Biology"],
    },
    CategoryBucket {
        id: "science",
        label: "Science",
        raw_categories: &["Science", "Astronomy", "DataVisualization", "Electronics"],
    },
    CategoryBucket {
        id: "system",
        label: "System & Utilities",
        raw_categories: &[
            "System",
            "Utility",
            "Settings",
            "Monitor",
            "FileTools",
            "Archiving",
            "PackageManager",
            "Security",
            "TerminalEmulator",
            "Electronics",
        ],
    },
    CategoryBucket {
        id: "fonts",
        label: "Fonts",
        raw_categories: &["Font", "Fonts"],
    },
    CategoryBucket {
        id: "addons",
        label: "Add-ons & Extensions",
        raw_categories: &["Addons", "ShellExtensions"],
    },
];

/// Resolve a raw AppStream category (or bucket id) to its browse bucket, if any.
pub fn bucket_for_category(raw: &str) -> Option<&'static CategoryBucket> {
    CATEGORY_BUCKETS.iter().find(|bucket| {
        bucket.id.eq_ignore_ascii_case(raw)
            || bucket
                .raw_categories
                .iter()
                .any(|c| c.eq_ignore_ascii_case(raw))
    })
}

/// Canonical lowercase bucket ids an app belongs to, derived from its raw categories.
/// Desktop apps with no recognised category fall back to `system` (or no bucket when
/// `categories` is empty, so uncategorised add-ons don't pollute browse).
pub fn bucket_ids_for_app(
    categories: &[String],
    app_kind: AppKind,
    include_libraries: bool,
) -> Vec<&'static str> {
    if matches!(app_kind, AppKind::Library | AppKind::Runtime) && !include_libraries {
        return Vec::new();
    }
    // Raw RPM CLI rows (16k+ `cli_tool` entries categorised |CLI|System|) are browsed
    // in the CLI & Dev view, not storefront categories — counting them here produced
    // "17,000 apps" tiles whose contents never matched the results.
    if matches!(
        app_kind,
        AppKind::CliTool | AppKind::CliCurated | AppKind::Console
    ) {
        return Vec::new();
    }
    let mut ids: Vec<&'static str> = Vec::new();
    for cat in categories {
        if let Some(bucket) = bucket_for_category(cat)
            && !ids.contains(&bucket.id)
        {
            ids.push(bucket.id);
        }
    }
    if ids.is_empty() && app_kind == AppKind::Desktop && !categories.is_empty() {
        ids.push("system");
    }
    ids
}

/// Does an app in `categories` belong to `bucket_id` (or directly to a raw category)?
pub fn app_matches_category(categories: &[String], app_kind: AppKind, category: &str) -> bool {
    if category.is_empty() {
        return true;
    }
    if let Some(bucket) = bucket_for_category(category) {
        if matches!(
            app_kind,
            AppKind::CliTool | AppKind::CliCurated | AppKind::Console
        ) {
            return false;
        }
        return categories.iter().any(|c| {
            bucket
                .raw_categories
                .iter()
                .any(|raw| raw.eq_ignore_ascii_case(c))
        });
    }
    categories.iter().any(|c| c.eq_ignore_ascii_case(category))
        || (AppKind::CliCurated == app_kind
            && category.eq_ignore_ascii_case("cli")
            && categories.iter().any(|c| c.eq_ignore_ascii_case("CLI")))
}

fn is_noise_package(name_norm: &str, pkg_names: &[String]) -> bool {
    const SUFFIXES: &[&str] = &[
        "-devel",
        "-debuginfo",
        "-debugsource",
        "-doc",
        "-docs",
        "-static",
    ];
    if SUFFIXES.iter().any(|s| name_norm.ends_with(s)) {
        return true;
    }
    !pkg_names.is_empty()
        && pkg_names
            .iter()
            .all(|p| SUFFIXES.iter().any(|s| p.ends_with(s)))
}

fn merge_seed(
    map: &mut HashMap<i64, CandidateSeed>,
    app_id: i64,
    score: f64,
    matched_binary: Option<String>,
    bm25_score: f64,
) {
    map.entry(app_id)
        .and_modify(|e| {
            if score > e.prelim_score {
                e.prelim_score = score;
            }
            if bm25_score > e.bm25_score {
                e.bm25_score = bm25_score;
            }
            if e.matched_binary.is_none() && matched_binary.is_some() {
                e.matched_binary = matched_binary.clone();
            }
        })
        .or_insert(CandidateSeed {
            prelim_score: score,
            bm25_score,
            matched_binary,
        });
}

/// Compute the tightest exclusive UTF-8 string upper bound for B-tree prefix range scans
/// (`col >= prefix AND col < prefix_upper_bound(prefix)`).
pub(crate) fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = u32::from(last).saturating_add(1);
        while next <= u32::from(char::MAX) {
            if let Some(c) = char::from_u32(next) {
                chars.push(c);
                return Some(chars.into_iter().collect());
            }
            next += 1;
        }
    }
    None
}

fn build_fts_main_query(q: &str, use_and: bool) -> Option<String> {
    let tokens: Vec<String> = q
        .split_whitespace()
        .map(sanitize_fts_token)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let joiner = if use_and { " AND " } else { " OR " };
    let parts: Vec<String> = tokens
        .into_iter()
        .map(|t| {
            if t.chars().count() >= 2 {
                format!("\"{t}\"*")
            } else {
                format!("\"{t}\"")
            }
        })
        .collect();
    Some(parts.join(joiner))
}

fn build_trigram_infix_query(q: &str) -> Option<String> {
    let tokens: Vec<String> = q
        .split_whitespace()
        .map(sanitize_fts_token)
        .filter(|t| t.chars().count() >= 3)
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let parts: Vec<String> = tokens.into_iter().map(|t| format!("\"{t}\"")).collect();
    Some(parts.join(" AND "))
}

fn build_trigram_typo_query(q: &str) -> Option<String> {
    let mut grams = Vec::new();
    let mut seen = HashSet::new();

    for raw_tok in q.split_whitespace() {
        let tok = sanitize_fts_token(raw_tok);
        let chars: Vec<char> = tok.chars().collect();
        if chars.len() < 4 {
            continue;
        }
        for win in chars.windows(3) {
            let g: String = win.iter().collect();
            if seen.insert(g.clone()) {
                grams.push(format!("\"{g}\""));
            }
            if grams.len() >= 12 {
                break;
            }
        }
    }

    if grams.is_empty() {
        None
    } else {
        Some(grams.join(" OR "))
    }
}

fn sanitize_fts_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '+' | '#' | '_' | '-' | '.'))
        .collect()
}

fn split_query_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn parse_bool_opt(s: &str, default_val: bool) -> bool {
    match s.to_ascii_lowercase().as_str() {
        "" | "1" | "true" | "yes" | "y" | "on" => true,
        "0" | "false" | "no" | "n" | "off" => false,
        _ => default_val,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::CatalogBuilder;
    use crate::model::{
        AdvisoryPackage, AdvisoryRecord, AntiFeature, AppRecord, BinaryRecord, InstallScope,
        PackageRecord,
    };
    use crate::paths::BorealPaths;
    use std::time::Instant;
    use tempfile::TempDir;

    fn make_test_app(
        canonical_id: &str,
        name: &str,
        kind: AppKind,
        summary: &str,
        pop: f64,
    ) -> AppRecord {
        AppRecord {
            app_id: 0,
            canonical_id: canonical_id.to_string(),
            app_kind: kind,
            display_name: name.to_string(),
            name_norm: normalize_search_key(name),
            name_en: name.to_string(),
            summary: summary.to_string(),
            summary_en: summary.to_string(),
            description_md: Some(summary.to_string()),
            developer_name: None,
            homepage_url: None,
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("MIT".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: None,
            verify_detail: None,
            source_mask: source_bits::FLATPAK_FLATHUB,
            installed_mask: 0,
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: vec![],
            categories: vec!["Utility".to_string()],
            keywords: vec![],
            oars_rating_json: None,
            popularity_score: pop,
            desktop_id: None,
            aliases: vec![],
            updated_at: 0,
        }
    }

    fn make_pkg(app_id: i64, kind: SourceKind, origin: &str, name: &str) -> PackageRecord {
        PackageRecord {
            package_id: 0,
            app_id,
            source_kind: kind,
            origin: origin.to_string(),
            pkg_name: name.to_string(),
            pkg_name_norm: normalize_search_key(name),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: String::new(),
            is_installed: false,
            installed_evr: None,
            available_evr: Some("1.0.0".to_string()),
            has_update: false,
            install_reason: "unknown".to_string(),
            download_bytes: 0,
            install_bytes: 0,
            license_spdx: Some("MIT".to_string()),
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        }
    }

    fn insert_sourced_app(
        b: &mut CatalogBuilder,
        canonical_id: &str,
        display_name: &str,
        pop: f64,
        source_kind: SourceKind,
        origin: &str,
        pkg_name: &str,
    ) -> (i64, i64) {
        let mut app = make_test_app(
            canonical_id,
            display_name,
            AppKind::Desktop,
            "Browse regression test app",
            pop,
        );
        app.source_mask = crate::identity::source_bit_for(source_kind, origin);
        let app_id = b.insert_app(&app).unwrap();
        let pkg_id = b
            .insert_package(&make_pkg(app_id, source_kind, origin, pkg_name))
            .unwrap();
        (app_id, pkg_id)
    }

    fn insert_browse_app(
        b: &mut CatalogBuilder,
        canonical_id: &str,
        pop: f64,
        source_kind: SourceKind,
        origin: &str,
    ) -> (i64, i64) {
        insert_sourced_app(
            b,
            canonical_id,
            canonical_id,
            pop,
            source_kind,
            origin,
            canonical_id,
        )
    }

    #[test]
    fn parses_all_search_operators() {
        let p = ParsedQuery::parse(
            r#"bin:rg rpm:ripgrep flatpak:firefox installed:yes verified:true cat:"AudioVideo" cve:cve-2026-9999 fast search"#,
        );
        assert_eq!(p.bin_term.as_deref(), Some("rg"));
        assert_eq!(p.rpm_term.as_deref(), Some("ripgrep"));
        assert_eq!(p.flatpak_term.as_deref(), Some("firefox"));
        assert_eq!(p.installed, Some(true));
        assert_eq!(p.verified, Some(true));
        assert_eq!(p.category.as_deref(), Some("audiovideo"));
        assert_eq!(p.cve.as_deref(), Some("CVE-2026-9999"));
        assert_eq!(p.free_text, "fast search");
    }

    #[test]
    fn hybrid_search_handles_binaries_typos_infix_operators_filters_and_latency() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        // 1. Firefox (Wayland Native, Strict Sandbox, CVE-2026-4242, installed)
        let mut ff = make_test_app(
            "org.mozilla.firefox",
            "Firefox",
            AppKind::Desktop,
            "Fast, Private & Safe Web Browser",
            100.0,
        );
        ff.installed_mask = source_bits::FLATPAK_FLATHUB;
        ff.categories = vec!["Network".to_string(), "WebBrowser".to_string()];
        let ff_id = b.insert_app(&ff).unwrap();
        let ff_pkg = b
            .insert_package(&make_pkg(
                ff_id,
                SourceKind::Flatpak,
                "flathub",
                "org.mozilla.firefox",
            ))
            .unwrap();
        b.insert_binary(&BinaryRecord {
            bin_name: "firefox".to_string(),
            full_path: "/usr/bin/firefox".to_string(),
            package_id: ff_pkg,
            app_id: ff_id,
            is_primary: true,
        })
        .unwrap();
        b.insert_permission(
            ff_id,
            Some(ff_pkg),
            &PermissionEntry {
                perm_category: "socket".to_string(),
                perm_target: "wayland".to_string(),
                access_mode: "allow".to_string(),
                risk_tier: "safe".to_string(),
                is_overridden: false,
                source: "static_manifest".to_string(),
            },
        )
        .unwrap();
        b.insert_advisory(&AdvisoryRecord {
            advisory_id: "FEDORA-2026-4242".to_string(),
            advisory_type: "security".to_string(),
            severity: "critical".to_string(),
            title: "Firefox CVE".to_string(),
            description: String::new(),
            issued_at: 1000,
            cve_ids: vec!["CVE-2026-4242".to_string()],
            bz_ids: vec![],
            bodhi_url: None,
            packages: vec![AdvisoryPackage {
                pkg_name: "org.mozilla.firefox".to_string(),
                arch: "x86_64".to_string(),
                fixed_evr: "138.0".to_string(),
                affects_installed: true,
            }],
        })
        .unwrap();

        // 2. ripgrep (CLI curated, binary `rg`)
        let rg = make_test_app(
            "cli:ripgrep",
            "ripgrep",
            AppKind::CliCurated,
            "Line-oriented regex search tool",
            90.0,
        );
        let rg_id = b.insert_app(&rg).unwrap();
        let rg_pkg = b
            .insert_package(&make_pkg(rg_id, SourceKind::Rpm, "fedora", "ripgrep"))
            .unwrap();
        b.insert_binary(&BinaryRecord {
            bin_name: "rg".to_string(),
            full_path: "/usr/bin/rg".to_string(),
            package_id: rg_pkg,
            app_id: rg_id,
            is_primary: true,
        })
        .unwrap();

        // 3. fd-find (CLI curated, binary `fd`)
        let fd = make_test_app(
            "cli:fd-find",
            "fd-find",
            AppKind::CliCurated,
            "Simple, fast and user-friendly alternative to find",
            85.0,
        );
        let fd_id = b.insert_app(&fd).unwrap();
        let fd_pkg = b
            .insert_package(&make_pkg(fd_id, SourceKind::Rpm, "fedora", "fd-find"))
            .unwrap();
        b.insert_binary(&BinaryRecord {
            bin_name: "fd".to_string(),
            full_path: "/usr/bin/fd".to_string(),
            package_id: fd_pkg,
            app_id: fd_id,
            is_primary: true,
        })
        .unwrap();

        // 4. ffmpeg (CLI curated, infix test `ffmp`)
        let ffmpeg = make_test_app(
            "cli:ffmpeg",
            "ffmpeg",
            AppKind::CliCurated,
            "Multimedia framework to decode, encode, transcode",
            88.0,
        );
        let ffmp_id = b.insert_app(&ffmpeg).unwrap();
        let ffmp_pkg = b
            .insert_package(&make_pkg(ffmp_id, SourceKind::Rpm, "fedora", "ffmpeg-free"))
            .unwrap();
        b.insert_binary(&BinaryRecord {
            bin_name: "ffmpeg".to_string(),
            full_path: "/usr/bin/ffmpeg".to_string(),
            package_id: ffmp_pkg,
            app_id: ffmp_id,
            is_primary: true,
        })
        .unwrap();

        // 5. Noisy -devel library and proprietary app with anti-feature
        let mut dev_pkg = make_test_app(
            "rpm:firefox-devel",
            "firefox-devel",
            AppKind::Library,
            "Development headers for firefox",
            1.0,
        );
        dev_pkg.is_verified = false;
        let dev_id = b.insert_app(&dev_pkg).unwrap();
        b.insert_package(&make_pkg(
            dev_id,
            SourceKind::Rpm,
            "fedora",
            "firefox-devel",
        ))
        .unwrap();

        let mut obsidian = make_test_app(
            "md.obsidian.Obsidian",
            "Obsidian",
            AppKind::Desktop,
            "Private markdown knowledge base",
            80.0,
        );
        obsidian.is_foss = false;
        obsidian.trust_tier = TrustTier::Tier2VerifiedUpstreamBinary;
        let obs_id = b.insert_app(&obsidian).unwrap();
        let obs_pkg = b
            .insert_package(&make_pkg(
                obs_id,
                SourceKind::Flatpak,
                "flathub",
                "md.obsidian.Obsidian",
            ))
            .unwrap();
        b.insert_anti_feature(
            obs_id,
            Some(obs_pkg),
            &AntiFeature {
                code: "PROPRIETARY_LICENSE".to_string(),
                severity: "warn".to_string(),
                evidence_url: None,
                detail: "Proprietary".to_string(),
            },
            1000,
        )
        .unwrap();

        // AntiGravity regression corpus: junk games whose names subsequence-match
        // the query "antigravity" (Atlantik, PedantiK, Luanti) plus the one near-match.
        for (cid, name, cat) in [
            ("org.kde.atlantik", "Atlantik", "BoardGame"),
            ("net.krafting.PedantiK", "PedantiK", "Game"),
            ("org.luanti.luanti", "Luanti", "Simulation"),
            ("nogravity", "NoGravity", "Game"),
        ] {
            let mut app = make_test_app(cid, name, AppKind::Desktop, "A game", 50.0);
            app.categories = vec!["Game".to_string(), cat.to_string()];
            let id = b.insert_app(&app).unwrap();
            b.insert_package(&make_pkg(id, SourceKind::Flatpak, "flathub", cid))
                .unwrap();
        }

        // Add 2,000 filler packages to validate sub-10ms search latency over non-trivial corpus.
        b.connection_mut()
            .execute_batch("BEGIN TRANSACTION;")
            .unwrap();
        for i in 0..2000 {
            let filler = make_test_app(
                &format!("rpm:tool-{i}"),
                &format!("tool-{i}"),
                AppKind::CliTool,
                &format!("Generic utility package number {i} for testing"),
                (i % 20) as f64,
            );
            let id = b.insert_app(&filler).unwrap();
            b.insert_package(&make_pkg(
                id,
                SourceKind::Rpm,
                "fedora",
                &format!("tool-{i}"),
            ))
            .unwrap();
        }
        b.connection_mut().execute_batch("COMMIT;").unwrap();

        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let default_filters = SearchFilters::default();

        // 1-2 char CLI binary lookup (`rg` -> `ripgrep`, `fd` -> `fd-find`)
        let t0 = Instant::now();
        let rg_hits = engine.search(&db, "rg", &default_filters).unwrap();
        let rg_elapsed = t0.elapsed();
        assert!(!rg_hits.is_empty());
        assert_eq!(rg_hits[0].canonical_id, "cli:ripgrep");
        assert_eq!(rg_hits[0].matched_binary.as_deref(), Some("rg"));
        assert!(
            rg_elapsed.as_millis() < 25,
            "expected fast B-tree seek for 'rg', took {rg_elapsed:?}"
        );

        let fd_hits = engine.search(&db, "fd", &default_filters).unwrap();
        assert_eq!(fd_hits[0].canonical_id, "cli:fd-find");
        assert_eq!(fd_hits[0].matched_binary.as_deref(), Some("fd"));

        // Typo rescue (`firfox` -> `Firefox`)
        let typo_hits = engine.search(&db, "firfox", &default_filters).unwrap();
        assert!(
            !typo_hits.is_empty(),
            "expected trigram typo rescue for 'firfox'"
        );
        assert_eq!(typo_hits[0].canonical_id, "org.mozilla.firefox");

        // Infix substring rescue (`ffmp` -> `ffmpeg`)
        let infix_hits = engine.search(&db, "ffmp", &default_filters).unwrap();
        assert!(!infix_hits.is_empty());
        assert_eq!(infix_hits[0].canonical_id, "cli:ffmpeg");

        // Library exclusion by default (`firefox-devel` hidden unless include_libraries=true)
        let ff_hits = engine.search(&db, "firefox", &default_filters).unwrap();
        assert_eq!(ff_hits[0].canonical_id, "org.mozilla.firefox");
        assert!(
            !ff_hits
                .iter()
                .any(|h| h.canonical_id == "rpm:firefox-devel")
        );

        // Operators: cve:, cat:, bin:, rpm:, flatpak:, installed:, verified:
        let cve_hits = engine
            .search(&db, "cve:CVE-2026-4242", &default_filters)
            .unwrap();
        assert_eq!(cve_hits.len(), 1);
        assert_eq!(cve_hits[0].canonical_id, "org.mozilla.firefox");

        let bin_hits = engine.search(&db, "bin:rg", &default_filters).unwrap();
        assert_eq!(bin_hits[0].canonical_id, "cli:ripgrep");

        let rpm_hits = engine.search(&db, "rpm:ripgrep", &default_filters).unwrap();
        assert_eq!(rpm_hits[0].canonical_id, "cli:ripgrep");

        let fp_hits = engine
            .search(&db, "flatpak:firefox", &default_filters)
            .unwrap();
        assert_eq!(fp_hits[0].canonical_id, "org.mozilla.firefox");

        let cat_hits = engine
            .search(&db, "cat:WebBrowser", &default_filters)
            .unwrap();
        assert_eq!(cat_hits.len(), 1);
        assert_eq!(cat_hits[0].canonical_id, "org.mozilla.firefox");

        // Multi-word FTS5 BM25 query
        let bm25_hits = engine.search(&db, "web browser", &default_filters).unwrap();
        assert_eq!(bm25_hits[0].canonical_id, "org.mozilla.firefox");

        // Explicit `-devel` query overrides library suppression
        let devel_hits = engine
            .search(&db, "firefox-devel", &default_filters)
            .unwrap();
        assert!(
            devel_hits
                .iter()
                .any(|h| h.canonical_id == "rpm:firefox-devel")
        );

        // CLI-only filter excludes desktop apps
        let cli_filters = SearchFilters {
            cli_only: true,
            ..Default::default()
        };
        let cli_hits = engine.search(&db, "ripgrep", &cli_filters).unwrap();
        assert_eq!(cli_hits[0].canonical_id, "cli:ripgrep");
        let no_desktop = engine.search(&db, "firefox", &cli_filters).unwrap();
        assert!(
            !no_desktop
                .iter()
                .any(|h| h.canonical_id == "org.mozilla.firefox")
        );

        // Strict filters: strict_sandbox_only + wayland_only + foss_only + zero_anti_features
        let strict_filters = SearchFilters {
            strict_sandbox_only: true,
            wayland_only: true,
            foss_only: true,
            zero_anti_features: true,
            verified_only: true,
            source_origin: Some("flathub".to_string()),
            ..Default::default()
        };
        let strict_hits = engine.search(&db, "", &strict_filters).unwrap();
        assert_eq!(strict_hits.len(), 1);
        assert_eq!(strict_hits[0].canonical_id, "org.mozilla.firefox");

        // AntiGravity regression: searching a non-existent app must not flood
        // results with subsequence-matching junk games.
        let anti_hits = engine.search(&db, "antigravity", &default_filters).unwrap();
        assert!(
            anti_hits.len() <= 2,
            "antigravity should return at most the near-match, got {:?}",
            anti_hits
                .iter()
                .map(|h| &h.canonical_id)
                .collect::<Vec<_>>()
        );
        if let Some(top) = anti_hits.first() {
            assert_eq!(top.canonical_id, "nogravity");
        }
        assert!(
            !anti_hits
                .iter()
                .any(|h| h.canonical_id == "org.kde.atlantik"),
            "unrelated game leaked into antigravity results"
        );

        let atl_hits = engine.search(&db, "atlantik", &default_filters).unwrap();
        assert_eq!(atl_hits[0].canonical_id, "org.kde.atlantik");

        // Bucket operator: cat:games must contain only game-category apps.
        let game_hits = engine.search(&db, "cat:games", &default_filters).unwrap();
        assert!(!game_hits.is_empty(), "cat:games returned nothing");
        assert!(
            game_hits
                .iter()
                .any(|h| h.canonical_id == "org.kde.atlantik"),
            "cat:games missing a seeded game"
        );
        assert!(
            !game_hits
                .iter()
                .any(|h| h.canonical_id == "org.mozilla.firefox"),
            "games bucket leaked a non-game app"
        );

        // Bucket counts exclude library/runtime rows by default.
        let buckets = db.list_category_buckets(false).unwrap();
        let games = buckets
            .iter()
            .find(|(id, _, _)| id == "games")
            .expect("games bucket");
        assert!(
            games.2 >= 4,
            "expected at least 4 seeded games, got {}",
            games.2
        );

        // Latency benchmark across multiple warm queries
        let bench_queries = [
            "rg",
            "fd",
            "firefox",
            "firfox",
            "ffmp",
            "web browser",
            "tool-1999",
        ];
        let start = Instant::now();
        for q in bench_queries {
            let res = engine.search(&db, q, &default_filters).unwrap();
            assert!(!res.is_empty(), "expected results for {q}");
        }
        let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / bench_queries.len() as f64;
        assert!(
            avg_ms < 10.0,
            "expected average hybrid search latency <10ms, got {avg_ms:.2}ms"
        );
    }

    #[test]
    fn browse_source_origin_filter_applies_before_limit() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        // Most popular apps belong to other origins and would fill a LIMIT-5 window.
        for i in 0..10 {
            let cid = format!("org.example.rpm.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                100.0 - f64::from(i),
                SourceKind::Rpm,
                "fedora",
            );
        }
        // Less popular Flathub apps must still fill the requested page of 5.
        for i in 0..7 {
            let cid = format!("org.example.flathub.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                10.0 - f64::from(i),
                SourceKind::Flatpak,
                "flathub",
            );
        }
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();

        let filters = SearchFilters {
            source_origin: Some("FlatHub".to_string()),
            limit: 5,
            ..Default::default()
        };
        let hits = engine.search(&db, "", &filters).unwrap();
        assert_eq!(
            hits.len(),
            5,
            "expected a full page of flathub browse results, got {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert!(
            hits.iter()
                .all(|h| h.canonical_id.starts_with("org.example.flathub.")),
            "non-flathub app leaked: {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].canonical_id, "org.example.flathub.0");

        // Category LIKE placeholders are bound before the origin placeholder.
        let cat_filters = SearchFilters {
            source_origin: Some("flathub".to_string()),
            category: Some("system".to_string()),
            limit: 5,
            ..Default::default()
        };
        let cat_hits = engine.search(&db, "", &cat_filters).unwrap();
        assert_eq!(
            cat_hits.len(),
            5,
            "expected category + origin browse page, got {:?}",
            cat_hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert!(
            cat_hits
                .iter()
                .all(|h| h.canonical_id.starts_with("org.example.flathub.")),
            "category + origin browse returned wrong origin: {:?}",
            cat_hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn browse_zero_anti_features_filter_applies_before_limit() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        // High-popularity apps carry an anti-feature and must not consume the page.
        for i in 0..10 {
            let cid = format!("org.example.noisy.{i}");
            let app = make_test_app(
                &cid,
                &format!("Noisy App {i}"),
                AppKind::Desktop,
                "App with an anti-feature",
                100.0 - f64::from(i),
            );
            let id = b.insert_app(&app).unwrap();
            let pkg_id = b
                .insert_package(&make_pkg(id, SourceKind::Flatpak, "flathub", &cid))
                .unwrap();
            b.insert_anti_feature(
                id,
                Some(pkg_id),
                &AntiFeature {
                    code: "PROPRIETARY_LICENSE".to_string(),
                    severity: "warn".to_string(),
                    evidence_url: None,
                    detail: "Proprietary".to_string(),
                },
                1000,
            )
            .unwrap();
        }
        for i in 0..7 {
            let cid = format!("org.example.clean.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                10.0 - f64::from(i),
                SourceKind::Flatpak,
                "flathub",
            );
        }
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let filters = SearchFilters {
            zero_anti_features: true,
            limit: 5,
            ..Default::default()
        };
        let hits = engine.search(&db, "", &filters).unwrap();
        assert_eq!(
            hits.len(),
            5,
            "expected a full page of clean browse results, got {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert!(
            hits.iter()
                .all(|h| h.canonical_id.starts_with("org.example.clean.")),
            "anti-feature app leaked: {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].canonical_id, "org.example.clean.0");
    }

    #[test]
    fn browse_strict_sandbox_and_wayland_post_filters_scan_full_catalog() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        // High-popularity RPM apps fail both strict-sandbox and Wayland post-filters.
        for i in 0..10 {
            let cid = format!("org.example.rpm.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                100.0 - f64::from(i),
                SourceKind::Rpm,
                "fedora",
            );
        }
        // Lower-popularity Flathub apps with only a Wayland socket pass both.
        for i in 0..7 {
            let cid = format!("org.example.wayland.{i}");
            let (app_id, pkg_id) = insert_browse_app(
                &mut b,
                &cid,
                10.0 - f64::from(i),
                SourceKind::Flatpak,
                "flathub",
            );
            b.insert_permission(
                app_id,
                Some(pkg_id),
                &PermissionEntry {
                    perm_category: "socket".to_string(),
                    perm_target: "wayland".to_string(),
                    access_mode: "allow".to_string(),
                    risk_tier: "safe".to_string(),
                    is_overridden: false,
                    source: "static_manifest".to_string(),
                },
            )
            .unwrap();
        }
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();

        for (label, filters) in [
            (
                "strict_sandbox_only",
                SearchFilters {
                    strict_sandbox_only: true,
                    limit: 5,
                    ..Default::default()
                },
            ),
            (
                "wayland_only",
                SearchFilters {
                    wayland_only: true,
                    limit: 5,
                    ..Default::default()
                },
            ),
        ] {
            let hits = engine.search(&db, "", &filters).unwrap();
            assert_eq!(
                hits.len(),
                5,
                "{label} expected a full page, got {:?}",
                hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
            );
            assert!(
                hits.iter()
                    .all(|h| h.canonical_id.starts_with("org.example.wayland.")),
                "{label} returned a non-matching app: {:?}",
                hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
            );
            assert_eq!(hits[0].canonical_id, "org.example.wayland.0");
        }
    }

    #[test]
    fn parse_source_filter_maps_display_labels_aliases_and_origins() {
        fn mask(mask: i64, origin_aliases: &'static [&'static str]) -> SourceFilter {
            SourceFilter::Mask {
                mask,
                origin_aliases,
            }
        }
        assert_eq!(
            parse_source_filter("flathub"),
            mask(source_bits::FLATPAK_FLATHUB, &["flathub"])
        );
        assert_eq!(
            parse_source_filter("Fedora-OCI"),
            mask(source_bits::FLATPAK_FEDORA_OCI, &[])
        );
        assert_eq!(
            parse_source_filter("fedora_flatpak"),
            mask(source_bits::FLATPAK_FEDORA_OCI, &[])
        );
        assert_eq!(
            parse_source_filter("flatpak"),
            mask(source_bits::FLATPAK_OTHER, &[])
        );
        assert_eq!(
            parse_source_filter("flatpak-other"),
            mask(source_bits::FLATPAK_OTHER, &[])
        );
        assert_eq!(
            parse_source_filter("Fedora RPM"),
            mask(source_bits::RPM_FEDORA, &[])
        );
        assert_eq!(
            parse_source_filter("3P-RPM"),
            mask(source_bits::RPM_THIRDPARTY, &[])
        );
        assert_eq!(
            parse_source_filter("third_party_rpm"),
            mask(source_bits::RPM_THIRDPARTY, &[])
        );
        assert_eq!(
            parse_source_filter("brew"),
            mask(source_bits::HOMEBREW, &["homebrew", "brew"])
        );
        assert_eq!(
            parse_source_filter("Homebrew"),
            mask(source_bits::HOMEBREW, &["homebrew", "brew"])
        );
        assert_eq!(
            parse_source_filter("distrobox"),
            mask(source_bits::DISTROBOX, &[])
        );
        assert_eq!(
            parse_source_filter("AppImage"),
            mask(source_bits::APPIMAGE, &[])
        );
        assert_eq!(parse_source_filter("rpm"), SourceFilter::KindRpm);
        assert_eq!(
            parse_source_filter("  CLI-Overlay "),
            SourceFilter::Origin("cli-overlay".to_string())
        );
        assert_eq!(
            parse_source_filter("com.openai.chatgpt"),
            SourceFilter::Origin("com.openai.chatgpt".to_string())
        );
    }

    #[test]
    fn browse_source_3p_rpm_label_filters_before_limit() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        // Higher-popularity Fedora RPM and Flathub apps must not crowd the page.
        for i in 0..10 {
            let cid = format!("org.example.fedora.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                100.0 - f64::from(i),
                SourceKind::Rpm,
                "fedora",
            );
        }
        for i in 0..10 {
            let cid = format!("org.example.flathub.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                90.0 - f64::from(i),
                SourceKind::Flatpak,
                "flathub",
            );
        }
        // Less popular third-party RPM apps must fill the requested page of 5.
        for i in 0..7 {
            let cid = format!("org.example.thirdparty.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                10.0 - f64::from(i),
                SourceKind::Rpm,
                "rpmfusion",
            );
        }
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let filters = SearchFilters {
            source_origin: Some("3p-rpm".to_string()),
            limit: 5,
            ..Default::default()
        };
        let hits = engine.search(&db, "", &filters).unwrap();
        assert_eq!(
            hits.len(),
            5,
            "expected full page of 3p-rpm results, got {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert!(
            hits.iter()
                .all(|h| h.canonical_id.starts_with("org.example.thirdparty.")),
            "non-3p-rpm app leaked into page: {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].canonical_id, "org.example.thirdparty.0");
    }

    #[test]
    fn browse_source_fedora_rpm_label_filters_rows() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        for i in 0..10 {
            let cid = format!("org.example.thirdparty.{i}");
            insert_browse_app(
                &mut b,
                &cid,
                100.0 - f64::from(i),
                SourceKind::Rpm,
                "rpmfusion",
            );
        }
        for i in 0..7 {
            let cid = format!("org.example.fedora.{i}");
            insert_browse_app(&mut b, &cid, 10.0 - f64::from(i), SourceKind::Rpm, "fedora");
        }
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let filters = SearchFilters {
            source_origin: Some("fedora-rpm".to_string()),
            limit: 5,
            ..Default::default()
        };
        let hits = engine.search(&db, "", &filters).unwrap();
        assert_eq!(
            hits.len(),
            5,
            "expected full page of fedora-rpm results, got {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert!(
            hits.iter()
                .all(|h| h.canonical_id.starts_with("org.example.fedora.")),
            "non-fedora-rpm app leaked into page: {:?}",
            hits.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].canonical_id, "org.example.fedora.0");
    }

    #[test]
    fn browse_source_raw_origins_and_rpm_kind_filter() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        insert_browse_app(
            &mut b,
            "org.example.flathub",
            100.0,
            SourceKind::Flatpak,
            "flathub",
        );
        insert_browse_app(
            &mut b,
            "org.example.fedora-rpm",
            90.0,
            SourceKind::Rpm,
            "fedora",
        );
        insert_browse_app(
            &mut b,
            "org.example.cli-overlay",
            80.0,
            SourceKind::Rpm,
            "cli-overlay",
        );
        insert_browse_app(
            &mut b,
            "org.example.custom-remote",
            70.0,
            SourceKind::Flatpak,
            "custom-remote",
        );
        insert_browse_app(
            &mut b,
            "org.example.fedora-oci",
            60.0,
            SourceKind::Flatpak,
            "fedora",
        );
        insert_browse_app(
            &mut b,
            "org.example.homebrew",
            50.0,
            SourceKind::Homebrew,
            "homebrew",
        );
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let search = |source: &str| -> Vec<String> {
            let filters = SearchFilters {
                source_origin: Some(source.to_string()),
                limit: 50,
                ..Default::default()
            };
            let mut ids: Vec<String> = engine
                .search(&db, "", &filters)
                .unwrap()
                .into_iter()
                .map(|h| h.canonical_id)
                .collect();
            ids.sort();
            ids
        };

        assert_eq!(search("flathub"), vec!["org.example.flathub"]);
        assert_eq!(search("FlatHub"), vec!["org.example.flathub"]);
        assert_eq!(
            search("fedora"),
            vec!["org.example.fedora-oci", "org.example.fedora-rpm"]
        );
        assert_eq!(search("cli-overlay"), vec!["org.example.cli-overlay"]);
        assert_eq!(search("custom-remote"), vec!["org.example.custom-remote"]);
        assert_eq!(search("homebrew"), vec!["org.example.homebrew"]);
        assert_eq!(search("brew"), vec!["org.example.homebrew"]);
        assert_eq!(
            search("rpm"),
            vec!["org.example.cli-overlay", "org.example.fedora-rpm"]
        );
        assert_eq!(search("3p-rpm"), vec!["org.example.cli-overlay"]);
        assert_eq!(search("3P-RPM"), vec!["org.example.cli-overlay"]);
        assert_eq!(search("fedora-rpm"), vec!["org.example.fedora-rpm"]);
        assert_eq!(search("Fedora RPM"), vec!["org.example.fedora-rpm"]);
        assert_eq!(search("fedora_rpm"), vec!["org.example.fedora-rpm"]);
        assert_eq!(search("flatpak"), vec!["org.example.custom-remote"]);
        assert_eq!(search("fedora-oci"), vec!["org.example.fedora-oci"]);
    }

    #[test]
    fn free_text_source_label_filter_matches_labels_and_raw_origins() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut b = CatalogBuilder::begin(&paths).unwrap();

        insert_sourced_app(
            &mut b,
            "org.mozilla.firefox",
            "Firefox",
            100.0,
            SourceKind::Flatpak,
            "flathub",
            "org.mozilla.firefox",
        );
        insert_sourced_app(
            &mut b,
            "rpm:firefox-fedora",
            "Firefox Fedora RPM",
            80.0,
            SourceKind::Rpm,
            "fedora",
            "firefox",
        );
        insert_sourced_app(
            &mut b,
            "rpm:firefox-third-party",
            "Firefox Third Party RPM",
            60.0,
            SourceKind::Rpm,
            "cli-overlay",
            "firefox",
        );
        b.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let engine = SearchEngine::new();
        let search = |source: &str| -> Vec<String> {
            let filters = SearchFilters {
                source_origin: Some(source.to_string()),
                limit: 50,
                ..Default::default()
            };
            let mut ids: Vec<String> = engine
                .search(&db, "firefox", &filters)
                .unwrap()
                .into_iter()
                .map(|h| h.canonical_id)
                .collect();
            ids.sort();
            ids
        };

        let all = engine
            .search(&db, "firefox", &SearchFilters::default())
            .unwrap();
        assert_eq!(
            all.len(),
            3,
            "expected all three Firefox fixtures, got {:?}",
            all.iter().map(|h| &h.canonical_id).collect::<Vec<_>>()
        );
        assert_eq!(search("3p-rpm"), vec!["rpm:firefox-third-party"]);
        assert_eq!(search("3P-RPM"), vec!["rpm:firefox-third-party"]);
        assert_eq!(search("fedora-rpm"), vec!["rpm:firefox-fedora"]);
        assert_eq!(search("Fedora RPM"), vec!["rpm:firefox-fedora"]);
        assert_eq!(search("flathub"), vec!["org.mozilla.firefox"]);
        assert_eq!(search("fedora"), vec!["rpm:firefox-fedora"]);
        assert_eq!(search("cli-overlay"), vec!["rpm:firefox-third-party"]);
        assert_eq!(
            search("rpm"),
            vec!["rpm:firefox-fedora", "rpm:firefox-third-party"]
        );
    }
}
