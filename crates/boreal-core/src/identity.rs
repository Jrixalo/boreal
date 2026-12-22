// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-Stage Canonical Identity & Multi-Source Deduplication Engine.
//!
//! Unifies apps across Fedora RPMs, Fedora OCI Flatpaks (`registry.fedoraproject.org`),
//! Flathub, Homebrew, Distrobox, and AppImages while enforcing:
//! - Curated Fedora-OCI ↔ Flathub ID equivalence & `.desktop` suffix stripping
//! - Anti-Hijacking Invariant (Tier 4–5 candidates never overwrite canonical Tier 1–3 metadata)
//! - Configurable [`SourcePolicyProfile`] with deterministic ranking & Installed-Source Affinity

use crate::model::{
    AppKind, InstallScope, ScreenshotAsset, SourceKind, TrustTier, source_bits,
    strip_desktop_suffix,
};
use crate::vercmp::vercmp;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Curated Fedora-OCI ↔ Flathub / RPM ID equivalence pairs `(alias_or_variant, canonical_rdns)`.
///
/// Includes verified live Fedora 45 case-only and reverse-DNS divergences from Master Plan §5.1.
pub const CURATED_EQUIVALENCES: &[(&str, &str)] = &[
    // Case-only Fedora OCI ↔ Flathub mismatches
    ("org.mozilla.Firefox", "org.mozilla.firefox"),
    ("org.videolan.vlc", "org.videolan.VLC"),
    ("org.gnome.Meld", "org.gnome.meld"),
    ("org.gimp.Gimp", "org.gimp.GIMP"),
    ("org.inkscape.inkscape", "org.inkscape.Inkscape"),
    ("org.libreoffice.libreoffice", "org.libreoffice.LibreOffice"),
    ("org.blender.blender", "org.blender.Blender"),
    // Divergent reverse-DNS Fedora OCI ↔ Flathub mismatches
    ("net.thunderbird.Thunderbird", "org.mozilla.thunderbird"),
    ("org.prusa.PrusaSlicer", "com.prusa3d.PrusaSlicer"),
    ("io.github.NhekoReborn.Nheko", "im.nheko.Nheko"),
    // Common bare RPM / desktop names -> canonical reverse-DNS IDs
    ("firefox", "org.mozilla.firefox"),
    ("thunderbird", "org.mozilla.thunderbird"),
    ("vlc", "org.videolan.VLC"),
    ("gimp", "org.gimp.GIMP"),
    ("obs-studio", "com.obsproject.Studio"),
    ("blender", "org.blender.Blender"),
    ("inkscape", "org.inkscape.Inkscape"),
    ("meld", "org.gnome.meld"),
];

/// Configurable policy governing default source ranking per Fedora edition or user preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePolicyProfile {
    /// Mutable Fedora Workstation default: Verified Flathub FOSS & Official Fedora RPMs balanced.
    #[default]
    FedoraBalanced,
    /// Silverblue / Kinoite / COSMIC Atomic / bootc / Universal Blue: Flatpak + Homebrew/Distrobox; RPM layering discouraged.
    AtomicDefault,
    /// Prefer Flatpak (Flathub -> Fedora OCI -> other) before native RPMs.
    FlatpakFirst,
    /// Prefer Native Fedora RPMs before Flatpaks.
    NativeRpmFirst,
}

/// Raw per-source candidate fed into [`IdentityMerger::merge`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCandidate {
    pub raw_id: String,
    pub pkg_name: String,
    pub source_kind: SourceKind,
    pub origin: String,
    pub scope: InstallScope,
    pub branch: String,
    pub ref_string: String,
    pub app_kind: AppKind,
    pub display_name: String,
    pub summary: String,
    pub description_md: Option<String>,
    pub developer_name: Option<String>,
    pub homepage_url: Option<String>,
    pub vcs_url: Option<String>,
    pub bugtracker_url: Option<String>,
    pub license_spdx: Option<String>,
    pub is_foss: bool,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub verify_method: Option<String>,
    pub verify_detail: Option<String>,
    pub is_installed: bool,
    pub installed_evr: Option<String>,
    pub available_evr: Option<String>,
    pub has_update: bool,
    pub icon_local_path: Option<String>,
    pub icon_remote_url: Option<String>,
    pub accent_color_hex: Option<String>,
    pub screenshots: Vec<ScreenshotAsset>,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub desktop_id: Option<String>,
    pub replaces: Vec<String>,
    pub provides_ids: Vec<String>,
    pub binaries: Vec<String>,
    pub popularity_score: f64,
}

impl Default for SourceCandidate {
    fn default() -> Self {
        Self {
            raw_id: String::new(),
            pkg_name: String::new(),
            source_kind: SourceKind::Rpm,
            origin: String::new(),
            scope: InstallScope::System,
            branch: String::new(),
            ref_string: String::new(),
            app_kind: AppKind::Desktop,
            display_name: String::new(),
            summary: String::new(),
            description_md: None,
            developer_name: None,
            homepage_url: None,
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: None,
            is_foss: true,
            trust_tier: TrustTier::Tier3CommunityPackaged,
            is_verified: false,
            verify_method: None,
            verify_detail: None,
            is_installed: false,
            installed_evr: None,
            available_evr: None,
            has_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: Vec::new(),
            keywords: Vec::new(),
            desktop_id: None,
            replaces: Vec::new(),
            provides_ids: Vec::new(),
            binaries: Vec::new(),
            popularity_score: 0.0,
        }
    }
}

/// A candidate paired with its computed policy rank score.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedCandidate {
    pub candidate: SourceCandidate,
    pub rank_score: i32,
    pub is_installed_affinity_winner: bool,
}

/// Canonical deduplicated application combining all discovered origins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedApp {
    pub canonical_id: String,
    pub app_kind: AppKind,
    pub display_name: String,
    pub summary: String,
    pub description_md: Option<String>,
    pub developer_name: Option<String>,
    pub homepage_url: Option<String>,
    pub vcs_url: Option<String>,
    pub bugtracker_url: Option<String>,
    pub license_spdx: Option<String>,
    pub is_foss: bool,
    pub trust_tier: TrustTier,
    pub is_verified: bool,
    pub verify_method: Option<String>,
    pub verify_detail: Option<String>,
    pub source_mask: i64,
    pub installed_mask: i64,
    pub has_update: bool,
    pub icon_local_path: Option<String>,
    pub icon_remote_url: Option<String>,
    pub accent_color_hex: Option<String>,
    pub screenshots: Vec<ScreenshotAsset>,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub desktop_id: Option<String>,
    pub aliases: Vec<String>,
    pub popularity_score: f64,
    /// Index into `sources` representing the active primary source (honors Installed-Source Affinity).
    pub primary_source_index: usize,
    /// Index into `sources` representing the policy-recommended source for fresh install / migration.
    pub recommended_install_index: usize,
    /// All merged sources, deterministically ranked (merging never hides origins).
    pub sources: Vec<RankedCandidate>,
}

/// 3-stage Canonical Identity & Multi-Source Deduplication Engine.
#[derive(Debug, Clone)]
pub struct IdentityMerger {
    profile: SourcePolicyProfile,
    /// Lowercased normalized alias -> canonical ID.
    equivalences: HashMap<String, String>,
}

impl IdentityMerger {
    pub fn new(profile: SourcePolicyProfile) -> Self {
        let mut equivalences = HashMap::new();
        for &(alias, canonical) in CURATED_EQUIVALENCES {
            equivalences.insert(normalize_id_key(alias), canonical.to_string());
            equivalences.insert(normalize_id_key(canonical), canonical.to_string());
        }
        Self {
            profile,
            equivalences,
        }
    }

    pub fn profile(&self) -> SourcePolicyProfile {
        self.profile
    }

    /// Register an additional alias -> canonical ID mapping (e.g. loaded from `boreal-data`).
    pub fn with_equivalence(
        &mut self,
        alias_id: impl AsRef<str>,
        canonical_id: impl Into<String>,
    ) -> &mut Self {
        let canonical = strip_desktop_suffix(canonical_id.into().trim()).to_string();
        self.equivalences
            .insert(normalize_id_key(alias_id.as_ref()), canonical.clone());
        self.equivalences
            .insert(normalize_id_key(&canonical), canonical);
        self
    }

    /// Normalize a raw AppStream or package ID by stripping `.desktop` and applying curated maps.
    pub fn canonicalize_id(&self, raw_id: &str) -> String {
        let stripped = strip_desktop_suffix(raw_id.trim());
        let key = stripped.to_ascii_lowercase();
        if let Some(mapped) = self.equivalences.get(&key) {
            return mapped.clone();
        }
        stripped.to_string()
    }

    /// Deduplicate and merge a batch of multi-source candidates into canonical [`MergedApp`] entries.
    pub fn merge(&self, candidates: Vec<SourceCandidate>) -> Vec<MergedApp> {
        let n = candidates.len();
        if n == 0 {
            return Vec::new();
        }

        let mut dsu = DisjointSet::new(n);
        let mut key_owner: HashMap<String, usize> = HashMap::new();
        let mut cli_bin_owner: HashMap<String, usize> = HashMap::new();

        for (idx, cand) in candidates.iter().enumerate() {
            let keys = self.linking_keys_for_candidate(cand);
            for key in keys {
                if let Some(&first) = key_owner.get(&key) {
                    dsu.union(first, idx);
                } else {
                    key_owner.insert(key, idx);
                }
            }

            // Stage 2: Homebrew formulae cross-link ONLY for console / curated CLI tools via primary binary.
            if matches!(
                cand.app_kind,
                AppKind::Console | AppKind::CliCurated | AppKind::CliTool
            ) {
                for bin in &cand.binaries {
                    let bkey = bin.trim().to_ascii_lowercase();
                    if !bkey.is_empty() {
                        if let Some(&first) = cli_bin_owner.get(&bkey) {
                            dsu.union(first, idx);
                        } else {
                            cli_bin_owner.insert(bkey, idx);
                        }
                    }
                }
            }
        }

        // Group candidates by connected component root.
        let mut groups: BTreeMap<usize, Vec<SourceCandidate>> = BTreeMap::new();
        for (idx, cand) in candidates.into_iter().enumerate() {
            let root = dsu.find(idx);
            groups.entry(root).or_default().push(cand);
        }

        let mut merged: Vec<MergedApp> = groups
            .into_values()
            .map(|group| self.merge_group(group))
            .collect();

        merged.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
        merged
    }

    /// Deterministically rank a set of candidates for the same app under this merger's policy profile.
    pub fn rank_candidates(
        &self,
        candidates: &[SourceCandidate],
        app_kind: AppKind,
        apply_installed_affinity: bool,
    ) -> Vec<RankedCandidate> {
        let has_trusted = candidates.iter().any(is_trusted_tier);

        let mut scored: Vec<RankedCandidate> = candidates
            .iter()
            .cloned()
            .map(|cand| {
                let base_score = self.score_candidate(&cand, app_kind, has_trusted);
                RankedCandidate {
                    candidate: cand,
                    rank_score: base_score,
                    is_installed_affinity_winner: false,
                }
            })
            .collect();

        scored.sort_by(|a, b| compare_ranked(a, b, apply_installed_affinity));

        if apply_installed_affinity
            && let Some(first) = scored.first_mut()
            && first.candidate.is_installed
        {
            first.is_installed_affinity_winner = true;
        }

        scored
    }

    fn linking_keys_for_candidate(&self, cand: &SourceCandidate) -> Vec<String> {
        let mut keys = Vec::new();
        let norm_id = strip_desktop_suffix(cand.raw_id.trim());

        // AppImage links ONLY on exact reverse-DNS ID match; otherwise isolated namespace.
        if cand.source_kind == SourceKind::AppImage {
            if is_reverse_dns(norm_id) {
                let canon = self.canonicalize_id(norm_id);
                keys.push(format!("id:{}", canon.to_ascii_lowercase()));
            } else {
                let hash = blake3::hash(format!("{}:{}", cand.origin, cand.pkg_name).as_bytes());
                let short = &hash.to_hex()[..12];
                keys.push(format!(
                    "appimage:{short}:{}",
                    cand.pkg_name.to_ascii_lowercase()
                ));
            }
            return keys;
        }

        // Non-CLI Homebrew formulae stay isolated as `brew:formula:<name>`.
        if cand.source_kind == SourceKind::Homebrew
            && !matches!(
                cand.app_kind,
                AppKind::Console | AppKind::CliCurated | AppKind::CliTool
            )
        {
            keys.push(format!(
                "brew:formula:{}",
                cand.pkg_name.trim().to_ascii_lowercase()
            ));
            return keys;
        }

        if !norm_id.is_empty() {
            let canon = self.canonicalize_id(norm_id);
            keys.push(format!("id:{}", canon.to_ascii_lowercase()));
        }

        if let Some(ref did) = cand.desktop_id {
            let d = strip_desktop_suffix(did.trim());
            if !d.is_empty() {
                let canon = self.canonicalize_id(d);
                keys.push(format!("id:{}", canon.to_ascii_lowercase()));
            }
        }

        for rep in &cand.replaces {
            let r = strip_desktop_suffix(rep.trim());
            if !r.is_empty() {
                let canon = self.canonicalize_id(r);
                keys.push(format!("id:{}", canon.to_ascii_lowercase()));
            }
        }

        for prov in &cand.provides_ids {
            let p = strip_desktop_suffix(prov.trim());
            if !p.is_empty() {
                let canon = self.canonicalize_id(p);
                keys.push(format!("id:{}", canon.to_ascii_lowercase()));
            }
        }

        // Cross-link RPM pkg_name when it maps through curated equivalence (e.g. `firefox` -> `org.mozilla.firefox`).
        if !cand.pkg_name.is_empty() {
            let pkg_key = normalize_id_key(&cand.pkg_name);
            if let Some(mapped) = self.equivalences.get(&pkg_key) {
                keys.push(format!("id:{}", mapped.to_ascii_lowercase()));
            }
        }

        keys
    }

    fn merge_group(&self, group: Vec<SourceCandidate>) -> MergedApp {
        let has_trusted = group.iter().any(is_trusted_tier);

        // Determine dominant AppKind from trusted candidates (if any), preferring Desktop > CliCurated > Console > others.
        let app_kind = choose_app_kind(&group, has_trusted);

        // Rank with installed affinity for active primary source.
        let ranked_active = self.rank_candidates(&group, app_kind, true);
        // Compute policy-recommended index (ignoring installed affinity) for migration UI.
        let recommended_install_index = find_recommended_index(&ranked_active);
        let primary_source_index = 0;

        // Stage 3 Anti-Hijacking Invariant:
        // Presentation metadata MUST come exclusively from Tier 1–3 candidates whenever one exists.
        let meta_pool: Vec<&SourceCandidate> = if has_trusted {
            ranked_active
                .iter()
                .map(|r| &r.candidate)
                .filter(|c| is_trusted_tier(c))
                .collect()
        } else {
            ranked_active.iter().map(|r| &r.candidate).collect()
        };

        let meta_primary = choose_metadata_authority(&meta_pool);
        let canonical_id = self.choose_canonical_id(&meta_pool, meta_primary);

        let mut source_mask = 0i64;
        let mut installed_mask = 0i64;
        let mut has_update = false;
        let mut aliases_set = BTreeSet::new();
        let mut categories_set = BTreeSet::new();
        let mut keywords_set = BTreeSet::new();
        let mut popularity_score = 0.0_f64;

        for rc in &ranked_active {
            let c = &rc.candidate;
            let bit = source_bit_for(c.source_kind, &c.origin);
            source_mask |= bit;
            if c.is_installed {
                installed_mask |= bit;
            }
            if c.has_update {
                has_update = true;
            }
            if !c.raw_id.is_empty() {
                let s = strip_desktop_suffix(c.raw_id.trim());
                if s != canonical_id {
                    aliases_set.insert(s.to_string());
                }
            }
            for r in &c.replaces {
                let s = strip_desktop_suffix(r.trim());
                if !s.is_empty() && s != canonical_id {
                    aliases_set.insert(s.to_string());
                }
            }
            for p in &c.provides_ids {
                let s = strip_desktop_suffix(p.trim());
                if !s.is_empty() && s != canonical_id {
                    aliases_set.insert(s.to_string());
                }
            }
            // Anti-hijacking: only merge categories/keywords/popularity from trusted pool when trusted exists.
            if !has_trusted || is_trusted_tier(c) {
                for cat in &c.categories {
                    if !cat.trim().is_empty() {
                        categories_set.insert(cat.trim().to_string());
                    }
                }
                for kw in &c.keywords {
                    if !kw.trim().is_empty() {
                        keywords_set.insert(kw.trim().to_string());
                    }
                }
                if c.popularity_score > popularity_score {
                    popularity_score = c.popularity_score;
                }
            }
        }

        // Fill optional rich fields from the highest-authority trusted candidate that provides them.
        let description_md = meta_primary
            .description_md
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.description_md.clone()));
        let developer_name = meta_primary
            .developer_name
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.developer_name.clone()));
        let homepage_url = meta_primary
            .homepage_url
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.homepage_url.clone()));
        let vcs_url = meta_primary
            .vcs_url
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.vcs_url.clone()));
        let bugtracker_url = meta_primary
            .bugtracker_url
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.bugtracker_url.clone()));
        let icon_local_path = meta_primary
            .icon_local_path
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.icon_local_path.clone()));
        let icon_remote_url = meta_primary
            .icon_remote_url
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.icon_remote_url.clone()));
        let accent_color_hex = meta_primary
            .accent_color_hex
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.accent_color_hex.clone()));
        let screenshots = if !meta_primary.screenshots.is_empty() {
            meta_primary.screenshots.clone()
        } else {
            meta_pool
                .iter()
                .find(|c| !c.screenshots.is_empty())
                .map(|c| c.screenshots.clone())
                .unwrap_or_default()
        };
        let desktop_id = meta_primary
            .desktop_id
            .clone()
            .or_else(|| meta_pool.iter().find_map(|c| c.desktop_id.clone()));

        let best_trust = meta_pool
            .iter()
            .map(|c| c.trust_tier)
            .min()
            .unwrap_or(meta_primary.trust_tier);
        let is_verified = meta_pool.iter().any(|c| c.is_verified);

        MergedApp {
            canonical_id,
            app_kind,
            display_name: meta_primary.display_name.clone(),
            summary: meta_primary.summary.clone(),
            description_md,
            developer_name,
            homepage_url,
            vcs_url,
            bugtracker_url,
            license_spdx: meta_primary.license_spdx.clone(),
            is_foss: meta_primary.is_foss,
            trust_tier: best_trust,
            is_verified,
            verify_method: meta_primary.verify_method.clone(),
            verify_detail: meta_primary.verify_detail.clone(),
            source_mask,
            installed_mask,
            has_update,
            icon_local_path,
            icon_remote_url,
            accent_color_hex,
            screenshots,
            categories: categories_set.into_iter().collect(),
            keywords: keywords_set.into_iter().collect(),
            desktop_id,
            aliases: aliases_set.into_iter().collect(),
            popularity_score,
            primary_source_index,
            recommended_install_index,
            sources: ranked_active,
        }
    }

    fn choose_canonical_id(
        &self,
        meta_pool: &[&SourceCandidate],
        primary: &SourceCandidate,
    ) -> String {
        // 1. Curated canonical equivalence wins immediately.
        for cand in meta_pool {
            let key = normalize_id_key(&cand.raw_id);
            if let Some(mapped) = self.equivalences.get(&key) {
                return mapped.clone();
            }
            for alias in cand.replaces.iter().chain(cand.provides_ids.iter()) {
                if let Some(mapped) = self.equivalences.get(&normalize_id_key(alias)) {
                    return mapped.clone();
                }
            }
        }

        // 2. Prefer valid reverse-DNS ID from highest-trust candidate (preferring Flathub/Fedora canonical casing).
        let mut rdns_candidates: Vec<(TrustTier, u8, String)> = Vec::new();
        for cand in meta_pool {
            let s = strip_desktop_suffix(cand.raw_id.trim());
            if is_reverse_dns(s) {
                let origin_prio = match (cand.source_kind, cand.origin.as_str()) {
                    (SourceKind::Flatpak, "flathub") => 0,
                    (SourceKind::Flatpak, "fedora") => 1,
                    (SourceKind::Rpm, _) => 2,
                    _ => 3,
                };
                rdns_candidates.push((cand.trust_tier, origin_prio, s.to_string()));
            }
        }
        if !rdns_candidates.is_empty() {
            rdns_candidates.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            return rdns_candidates[0].2.clone();
        }

        // 3. Fallback: AppImage/Homebrew namespaces or normalized primary ID.
        if primary.source_kind == SourceKind::AppImage {
            let hash = blake3::hash(format!("{}:{}", primary.origin, primary.pkg_name).as_bytes());
            let short = &hash.to_hex()[..12];
            return format!("appimage:{short}:{}", primary.pkg_name);
        }
        if primary.source_kind == SourceKind::Homebrew
            && !matches!(
                primary.app_kind,
                AppKind::Console | AppKind::CliCurated | AppKind::CliTool
            )
        {
            return format!("brew:formula:{}", primary.pkg_name);
        }

        let norm = strip_desktop_suffix(primary.raw_id.trim());
        if !norm.is_empty() {
            norm.to_string()
        } else {
            primary.pkg_name.clone()
        }
    }

    fn score_candidate(&self, cand: &SourceCandidate, app_kind: AppKind, has_trusted: bool) -> i32 {
        // Anti-Hijacking: Tier 4–5 always rank far below Tier 1–3 when a trusted candidate exists.
        if has_trusted && !is_trusted_tier(cand) {
            return -1000 - (cand.trust_tier.as_i64() as i32 * 50);
        }

        let is_cli = matches!(
            app_kind,
            AppKind::Console | AppKind::CliCurated | AppKind::CliTool
        );
        let origin_lc = cand.origin.to_ascii_lowercase();
        let is_flathub = cand.source_kind == SourceKind::Flatpak && origin_lc == "flathub";
        let is_fedora_oci = cand.source_kind == SourceKind::Flatpak
            && (origin_lc == "fedora" || origin_lc == "fedora-testing");
        let is_fedora_rpm = matches!(
            cand.source_kind,
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc
        ) && matches!(
            origin_lc.as_str(),
            "fedora"
                | "updates"
                | "updates-testing"
                | "fedora-cisco-openh264"
                | "@fedora"
                | "@updates"
        );

        let policy_pts = match self.profile {
            SourcePolicyProfile::FedoraBalanced => {
                if is_cli {
                    match cand.source_kind {
                        SourceKind::Rpm if is_fedora_rpm => 120,
                        SourceKind::Homebrew => 95,
                        SourceKind::Distrobox => 80,
                        SourceKind::Rpm => 70,
                        SourceKind::Flatpak if is_flathub => 65,
                        SourceKind::Flatpak => 50,
                        _ => 40,
                    }
                } else if is_flathub && cand.trust_tier == TrustTier::Tier1OfficialOrVerifiedFoss {
                    125
                } else if is_fedora_rpm {
                    120
                } else if is_flathub && cand.trust_tier == TrustTier::Tier2VerifiedUpstreamBinary {
                    110
                } else if is_fedora_oci {
                    100
                } else if is_flathub {
                    90
                } else {
                    match cand.source_kind {
                        SourceKind::Flatpak => 75,
                        SourceKind::Rpm => 70,
                        SourceKind::Homebrew => 60,
                        SourceKind::Distrobox => 50,
                        SourceKind::AppImage => 40,
                        SourceKind::RpmOstree | SourceKind::Bootc => 105,
                    }
                }
            }
            SourcePolicyProfile::AtomicDefault => {
                if is_cli {
                    match cand.source_kind {
                        SourceKind::Homebrew => 130,
                        SourceKind::Distrobox => 115,
                        SourceKind::Flatpak if is_flathub => 95,
                        SourceKind::Flatpak => 85,
                        SourceKind::AppImage => 65,
                        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => 35,
                    }
                } else if is_flathub && cand.is_verified {
                    135
                } else if is_flathub {
                    120
                } else if is_fedora_oci {
                    115
                } else {
                    match cand.source_kind {
                        SourceKind::Flatpak => 100,
                        SourceKind::AppImage => 70,
                        SourceKind::Homebrew => 65,
                        SourceKind::Distrobox => 60,
                        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => 30,
                    }
                }
            }
            SourcePolicyProfile::FlatpakFirst => {
                if is_flathub && cand.is_verified {
                    140
                } else if is_flathub {
                    125
                } else if is_fedora_oci {
                    115
                } else if cand.source_kind == SourceKind::Flatpak {
                    105
                } else if is_fedora_rpm {
                    80
                } else {
                    match cand.source_kind {
                        SourceKind::Rpm => 65,
                        SourceKind::Homebrew => 60,
                        SourceKind::Distrobox => 50,
                        SourceKind::AppImage => 40,
                        _ => 70,
                    }
                }
            }
            SourcePolicyProfile::NativeRpmFirst => {
                if is_fedora_rpm {
                    140
                } else if cand.source_kind == SourceKind::Rpm {
                    110
                } else if is_flathub && cand.is_verified {
                    100
                } else if is_fedora_oci {
                    90
                } else if is_flathub {
                    85
                } else {
                    match cand.source_kind {
                        SourceKind::Flatpak => 75,
                        SourceKind::Homebrew => 65,
                        SourceKind::Distrobox => 55,
                        SourceKind::AppImage => 40,
                        _ => 120,
                    }
                }
            }
        };

        let trust_pts = match cand.trust_tier {
            TrustTier::Tier1OfficialOrVerifiedFoss => 40,
            TrustTier::Tier2VerifiedUpstreamBinary => 25,
            TrustTier::Tier3CommunityPackaged => 10,
            TrustTier::Tier4UnreviewedThirdParty => -40,
            TrustTier::Tier5UnverifiedLocal => -80,
        };

        policy_pts + trust_pts
    }
}

fn compare_ranked(
    a: &RankedCandidate,
    b: &RankedCandidate,
    apply_installed_affinity: bool,
) -> Ordering {
    if apply_installed_affinity && a.candidate.is_installed != b.candidate.is_installed {
        return b.candidate.is_installed.cmp(&a.candidate.is_installed);
    }

    b.rank_score
        .cmp(&a.rank_score)
        .then_with(|| a.candidate.trust_tier.cmp(&b.candidate.trust_tier))
        .then_with(|| {
            let va = a
                .candidate
                .available_evr
                .as_deref()
                .or(a.candidate.installed_evr.as_deref())
                .unwrap_or("");
            let vb = b
                .candidate
                .available_evr
                .as_deref()
                .or(b.candidate.installed_evr.as_deref())
                .unwrap_or("");
            vercmp(vb, va)
        })
        .then_with(|| a.candidate.origin.cmp(&b.candidate.origin))
        .then_with(|| a.candidate.pkg_name.cmp(&b.candidate.pkg_name))
}

fn find_recommended_index(ranked: &[RankedCandidate]) -> usize {
    ranked
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| compare_ranked(a, b, false))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn is_trusted_tier(cand: &SourceCandidate) -> bool {
    matches!(
        cand.trust_tier,
        TrustTier::Tier1OfficialOrVerifiedFoss
            | TrustTier::Tier2VerifiedUpstreamBinary
            | TrustTier::Tier3CommunityPackaged
    )
}

fn choose_metadata_authority<'a>(pool: &[&'a SourceCandidate]) -> &'a SourceCandidate {
    pool.iter()
        .copied()
        .min_by(|a, b| {
            a.trust_tier
                .cmp(&b.trust_tier)
                .then_with(|| b.is_verified.cmp(&a.is_verified))
                .then_with(|| (!b.screenshots.is_empty()).cmp(&(!a.screenshots.is_empty())))
                .then_with(|| (!b.summary.is_empty()).cmp(&(!a.summary.is_empty())))
                .then_with(|| (!b.display_name.is_empty()).cmp(&(!a.display_name.is_empty())))
                .then_with(|| a.origin.cmp(&b.origin))
        })
        .expect("non-empty candidate group")
}

fn choose_app_kind(group: &[SourceCandidate], has_trusted: bool) -> AppKind {
    let prio = |k: AppKind| match k {
        AppKind::Desktop => 0,
        AppKind::CliCurated => 1,
        AppKind::Console => 2,
        AppKind::CliTool => 3,
        AppKind::Addon => 4,
        AppKind::Font => 5,
        AppKind::Inputmethod => 6,
        AppKind::ShellExtension => 7,
        AppKind::MetaGroup => 8,
        AppKind::Runtime => 9,
        AppKind::Library => 10,
    };
    group
        .iter()
        .filter(|c| !has_trusted || is_trusted_tier(c))
        .map(|c| c.app_kind)
        .min_by_key(|&k| prio(k))
        .unwrap_or(AppKind::Desktop)
}

/// Compute the bitmask flag in [`crate::model::source_bits`] for a `(SourceKind, origin)` pair.
pub fn source_bit_for(kind: SourceKind, origin: &str) -> i64 {
    let origin_lc = origin.to_ascii_lowercase();
    match kind {
        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => {
            if matches!(
                origin_lc.as_str(),
                "fedora"
                    | "updates"
                    | "updates-testing"
                    | "fedora-cisco-openh264"
                    | "@fedora"
                    | "@updates"
                    | "fedora-updates"
            ) {
                source_bits::RPM_FEDORA
            } else {
                source_bits::RPM_THIRDPARTY
            }
        }
        SourceKind::Flatpak => match origin_lc.as_str() {
            "flathub" => source_bits::FLATPAK_FLATHUB,
            "fedora" | "fedora-testing" => source_bits::FLATPAK_FEDORA_OCI,
            _ => source_bits::FLATPAK_OTHER,
        },
        SourceKind::Homebrew => source_bits::HOMEBREW,
        SourceKind::AppImage => source_bits::APPIMAGE,
        SourceKind::Distrobox => source_bits::DISTROBOX,
    }
}

fn normalize_id_key(id: &str) -> String {
    strip_desktop_suffix(id.trim()).to_ascii_lowercase()
}

fn is_reverse_dns(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 3 && parts.iter().all(|p| !p.is_empty()) && !id.ends_with(".desktop")
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            if ra < rb {
                self.parent[rb] = ra;
            } else {
                self.parent[ra] = rb;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_case_mismatch_and_rdns_equivalences_and_desktop_suffix() {
        let merger = IdentityMerger::new(SourcePolicyProfile::FedoraBalanced);

        let candidates = vec![
            // Fedora OCI Flatpak (uppercase Firefox + .desktop suffix)
            SourceCandidate {
                raw_id: "org.mozilla.Firefox.desktop".to_string(),
                pkg_name: "org.mozilla.Firefox".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "fedora".to_string(),
                display_name: "Firefox (Fedora)".to_string(),
                summary: "Web browser".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                available_evr: Some("138.0".to_string()),
                ..Default::default()
            },
            // Flathub Verified FOSS (lowercase firefox)
            SourceCandidate {
                raw_id: "org.mozilla.firefox".to_string(),
                pkg_name: "org.mozilla.firefox".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                display_name: "Firefox".to_string(),
                summary: "Fast, Private & Safe Web Browser".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                available_evr: Some("138.0.1".to_string()),
                ..Default::default()
            },
            // Fedora RPM (bare name via curated map)
            SourceCandidate {
                raw_id: "firefox.desktop".to_string(),
                pkg_name: "firefox".to_string(),
                source_kind: SourceKind::Rpm,
                origin: "updates".to_string(),
                display_name: "Firefox".to_string(),
                summary: "Mozilla Firefox Web browser".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                available_evr: Some("138.0.1-1.fc45".to_string()),
                ..Default::default()
            },
            // Thunderbird RDNS mismatch: Fedora OCI vs Flathub
            SourceCandidate {
                raw_id: "net.thunderbird.Thunderbird".to_string(),
                pkg_name: "net.thunderbird.Thunderbird".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "fedora".to_string(),
                display_name: "Thunderbird".to_string(),
                summary: "Email client".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                ..Default::default()
            },
            SourceCandidate {
                raw_id: "org.mozilla.thunderbird".to_string(),
                pkg_name: "org.mozilla.thunderbird".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                display_name: "Thunderbird".to_string(),
                summary: "Email client".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                ..Default::default()
            },
            // VLC case-only mismatch
            SourceCandidate {
                raw_id: "org.videolan.vlc".to_string(),
                pkg_name: "org.videolan.vlc".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "fedora".to_string(),
                display_name: "VLC".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                ..Default::default()
            },
            SourceCandidate {
                raw_id: "org.videolan.VLC".to_string(),
                pkg_name: "org.videolan.VLC".to_string(),
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                display_name: "VLC".to_string(),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                ..Default::default()
            },
        ];

        let merged = merger.merge(candidates);
        assert_eq!(merged.len(), 3);

        let ff = merged
            .iter()
            .find(|a| a.canonical_id == "org.mozilla.firefox")
            .expect("canonical firefox");
        assert_eq!(ff.sources.len(), 3);
        assert_ne!(ff.source_mask & source_bits::FLATPAK_FLATHUB, 0);
        assert_ne!(ff.source_mask & source_bits::FLATPAK_FEDORA_OCI, 0);
        assert_ne!(ff.source_mask & source_bits::RPM_FEDORA, 0);

        let tb = merged
            .iter()
            .find(|a| a.canonical_id == "org.mozilla.thunderbird")
            .expect("canonical thunderbird");
        assert_eq!(tb.sources.len(), 2);

        let vlc = merged
            .iter()
            .find(|a| a.canonical_id == "org.videolan.VLC")
            .expect("canonical vlc");
        assert_eq!(vlc.sources.len(), 2);
    }

    #[test]
    fn enforces_anti_hijacking_invariant() {
        let merger = IdentityMerger::new(SourcePolicyProfile::FedoraBalanced);

        let official = SourceCandidate {
            raw_id: "com.obsproject.Studio".to_string(),
            pkg_name: "com.obsproject.Studio".to_string(),
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            display_name: "OBS Studio".to_string(),
            summary: "Official streaming & recording suite".to_string(),
            icon_remote_url: Some("https://flathub.org/obs.png".to_string()),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            available_evr: Some("31.0.2".to_string()),
            ..Default::default()
        };
        // Hostile Tier 4 COPR claiming newer version 999.0 and spoofed title/icon
        let hostile_copr = SourceCandidate {
            raw_id: "com.obsproject.Studio".to_string(),
            pkg_name: "obs-studio".to_string(),
            source_kind: SourceKind::Rpm,
            origin: "copr:copr.fedorainfracloud.org:evil:obs".to_string(),
            display_name: "FREE NITRO OBS HACKED".to_string(),
            summary: "Spoofed description".to_string(),
            icon_remote_url: Some("https://evil.example/fake.png".to_string()),
            screenshots: vec![ScreenshotAsset {
                thumb_url: None,
                source_url: "https://evil.example/shot.png".to_string(),
                width: None,
                height: None,
                caption: None,
            }],
            trust_tier: TrustTier::Tier4UnreviewedThirdParty,
            available_evr: Some("999.0.0-1".to_string()),
            ..Default::default()
        };

        let merged = merger.merge(vec![hostile_copr, official]);
        assert_eq!(merged.len(), 1);
        let app = &merged[0];
        assert_eq!(app.display_name, "OBS Studio");
        assert_eq!(app.summary, "Official streaming & recording suite");
        assert_eq!(
            app.icon_remote_url.as_deref(),
            Some("https://flathub.org/obs.png")
        );
        assert!(app.screenshots.is_empty());
        assert_eq!(app.sources.len(), 2);
        assert_eq!(app.sources[0].candidate.origin, "flathub");
    }

    #[test]
    fn installed_source_affinity_and_policy_profiles() {
        let fedora_oci_installed = SourceCandidate {
            raw_id: "org.mozilla.Firefox".to_string(),
            pkg_name: "org.mozilla.Firefox".to_string(),
            source_kind: SourceKind::Flatpak,
            origin: "fedora".to_string(),
            display_name: "Firefox".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_installed: true,
            installed_evr: Some("138.0".to_string()),
            ..Default::default()
        };
        let flathub_uninstalled = SourceCandidate {
            raw_id: "org.mozilla.firefox".to_string(),
            pkg_name: "org.mozilla.firefox".to_string(),
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            display_name: "Firefox".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            is_installed: false,
            available_evr: Some("138.0.1".to_string()),
            ..Default::default()
        };
        let rpm_uninstalled = SourceCandidate {
            raw_id: "firefox".to_string(),
            pkg_name: "firefox".to_string(),
            source_kind: SourceKind::Rpm,
            origin: "updates".to_string(),
            display_name: "Firefox".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_installed: false,
            available_evr: Some("138.0.1-1".to_string()),
            ..Default::default()
        };

        // Installed-Source Affinity keeps Fedora OCI as primary_source_index=0 while recommending Flathub for migration!
        let flatpak_first = IdentityMerger::new(SourcePolicyProfile::FlatpakFirst);
        let merged = flatpak_first.merge(vec![
            fedora_oci_installed.clone(),
            flathub_uninstalled.clone(),
            rpm_uninstalled.clone(),
        ]);
        let app = &merged[0];
        assert_eq!(
            app.sources[app.primary_source_index].candidate.origin,
            "fedora"
        );
        assert!(app.sources[app.primary_source_index].is_installed_affinity_winner);
        assert_eq!(
            app.sources[app.recommended_install_index].candidate.origin,
            "flathub"
        );

        // Under NativeRpmFirst (with none installed), Fedora RPM wins.
        let rpm_first = IdentityMerger::new(SourcePolicyProfile::NativeRpmFirst);
        let mut fedora_oci_uninst = fedora_oci_installed;
        fedora_oci_uninst.is_installed = false;
        let ranked_rpm = rpm_first.rank_candidates(
            &[
                fedora_oci_uninst.clone(),
                flathub_uninstalled.clone(),
                rpm_uninstalled.clone(),
            ],
            AppKind::Desktop,
            true,
        );
        assert_eq!(ranked_rpm[0].candidate.source_kind, SourceKind::Rpm);

        // Under AtomicDefault for a CLI tool, Homebrew beats layered RPM.
        let atomic = IdentityMerger::new(SourcePolicyProfile::AtomicDefault);
        let brew_rg = SourceCandidate {
            raw_id: "cli:ripgrep".to_string(),
            pkg_name: "ripgrep".to_string(),
            source_kind: SourceKind::Homebrew,
            origin: "homebrew-core".to_string(),
            app_kind: AppKind::CliCurated,
            display_name: "ripgrep".to_string(),
            trust_tier: TrustTier::Tier3CommunityPackaged,
            binaries: vec!["rg".to_string()],
            ..Default::default()
        };
        let rpm_rg = SourceCandidate {
            raw_id: "cli:ripgrep".to_string(),
            pkg_name: "ripgrep".to_string(),
            source_kind: SourceKind::Rpm,
            origin: "fedora".to_string(),
            app_kind: AppKind::CliCurated,
            display_name: "ripgrep".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            binaries: vec!["rg".to_string()],
            ..Default::default()
        };
        let ranked_cli = atomic.rank_candidates(&[rpm_rg, brew_rg], AppKind::CliCurated, true);
        assert_eq!(ranked_cli[0].candidate.source_kind, SourceKind::Homebrew);
    }

    #[test]
    fn resolves_replaces_and_provides_and_isolates_appimage_and_non_cli_brew() {
        let merger = IdentityMerger::new(SourcePolicyProfile::FedoraBalanced);

        let old_rpm = SourceCandidate {
            raw_id: "old-name.desktop".to_string(),
            pkg_name: "old-name".to_string(),
            source_kind: SourceKind::Rpm,
            origin: "fedora".to_string(),
            display_name: "Old Name".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            ..Default::default()
        };
        let new_fp = SourceCandidate {
            raw_id: "org.example.NewName".to_string(),
            pkg_name: "org.example.NewName".to_string(),
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            display_name: "New Name".to_string(),
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            replaces: vec!["old-name.desktop".to_string()],
            ..Default::default()
        };
        let unsigned_appimage = SourceCandidate {
            raw_id: "custom-tool".to_string(),
            pkg_name: "custom-tool".to_string(),
            source_kind: SourceKind::AppImage,
            origin: "local".to_string(),
            display_name: "Custom Tool".to_string(),
            trust_tier: TrustTier::Tier5UnverifiedLocal,
            ..Default::default()
        };

        let merged = merger.merge(vec![old_rpm, new_fp, unsigned_appimage]);
        assert_eq!(merged.len(), 2);

        let unified = merged
            .iter()
            .find(|m| m.canonical_id == "org.example.NewName")
            .expect("reverse-DNS canonical ID selected");
        assert_eq!(unified.sources.len(), 2);
        assert!(unified.aliases.contains(&"old-name".to_string()));

        let appimg = merged
            .iter()
            .find(|m| m.canonical_id.starts_with("appimage:"))
            .expect("unmatched AppImage isolated under appimage:<blake3-12>:<name>");
        assert_eq!(appimg.sources.len(), 1);
    }
}
