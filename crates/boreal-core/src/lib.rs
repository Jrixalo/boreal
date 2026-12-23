// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
pub mod blueprint;
pub mod data_management;
pub mod db;
pub mod github_sources;
pub mod i18n;
pub mod identity;
pub mod layout;
pub mod legal;
pub mod model;
pub mod notices;
pub mod paths;
pub mod privacy;
pub mod search;
pub mod third_party;
pub mod trust;
pub mod vercmp;

pub use blueprint::{
    BlueprintDrift, BlueprintError, BlueprintOrigin, LiveAppState, LiveSystemState,
    PermissionDriftEntry, RepoDriftEntry, SourceMismatch, audit_drift, canonicalize_blueprint,
    from_yaml, to_yaml, validate_blueprint,
};
pub use db::{
    AutoMaskRecord, BootCoordinationRecord, CATALOG_SCHEMA_VERSION, CatalogBuilder, CatalogDb,
    CatalogStats, CatalogSwapReport, CoexistenceBackup, DbError, MediaCacheEntry,
    STATE_SCHEMA_VERSION, SearchDocInput, StateDb, SyncStateRecord, TxStepRecord, UserPinRecord,
};
pub use i18n::{
    FSI, FluentBundle, FluentValue, I18nError, LRI, PDI, PluralCategory, RLI, detect_system_locale,
    format_bytes_localized, is_rtl_locale, isolate_first_strong, isolate_ltr, normalize_locale_tag,
    plural_category,
};
pub use identity::{
    CURATED_EQUIVALENCES, IdentityMerger, MergedApp, RankedCandidate, SourceCandidate,
    SourcePolicyProfile, source_bit_for,
};
pub use layout::{LayoutProbe, MountEntry, parse_mountinfo, parse_mountinfo_detailed};
pub use model::*;
pub use paths::BorealPaths;
pub use search::{
    CATEGORY_BUCKETS, CategoryBucket, ParsedQuery, SearchEngine, app_matches_category,
    bucket_for_category, bucket_ids_for_app,
};
pub use trust::{
    AntiFeatureInput, ProvenanceInput, TrustInput, WaylandFitInput, assess_trust,
    classify_confinement, classify_provenance, classify_wayland_fit, detect_anti_features,
    is_foss_spdx,
};
pub use vercmp::{EvrParts, cmp_version_segment, parse_evr, vercmp};
