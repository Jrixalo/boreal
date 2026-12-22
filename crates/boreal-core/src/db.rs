// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Two-Database SQLite WAL persistence layer (Master Plan §10.1):
//!
//! 1. **`CatalogDb` / `CatalogBuilder`** (`$XDG_CACHE_HOME/boreal/catalog.g<N>.db` + atomic
//!    `catalog.current` symlink): disposable, generation-swapped read-only catalog with
//!    zero reader stalls, FTS5 `unicode61` + trigram indexes, and flock-safe old-generation GC.
//! 2. **`StateDb`** (`$XDG_STATE_HOME/boreal/state.db`, `synchronous=FULL`, `journal_mode=WAL`):
//!    durable user state, crash-recoverable transaction journal, boot coordination, auto-masks,
//!    pins/skips/soaks, media LRU tracking, and coexistence backups.

use crate::model::{
    AdvisoryPackage, AdvisoryRecord, AntiFeature, AppKind, AppRecord, BinaryRecord,
    CategoryAppPreview, CategoryShowcase, HomeCardDto, InstallScope, PackageRecord,
    PermissionEntry, ScreenshotAsset, SourceKind, TrustTier, TxRecord, TxState, UpdateLane,
    normalize_search_key,
};
use crate::paths::BorealPaths;
use crate::vercmp::vercmp;
use rusqlite::{Connection, InterruptHandle, OpenFlags, OptionalExtension, Row, params};
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs::{File, OpenOptions};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tracing::debug;

pub const CATALOG_SCHEMA_VERSION: &str = "1";
pub const STATE_SCHEMA_VERSION: &str = "1";

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("foreign key integrity violation in staged catalog: {0}")]
    ForeignKeyViolation(String),
    #[error("catalog database not found at {0}")]
    CatalogNotFound(PathBuf),
}

/// Summary statistics returned by [`CatalogDb::catalog_stats`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogStats {
    pub generation: Option<u64>,
    pub schema_version: Option<String>,
    pub apps_count: u64,
    pub packages_count: u64,
    pub binaries_count: u64,
    /// Number of installed apps and addons (`installed_mask != 0`), excluding
    /// `runtime` and `library` catalog rows. Matches the default
    /// `boreal search --installed` and GUI Installed view totals.
    pub installed_apps_count: u64,
    pub updatable_apps_count: u64,
    pub security_updates_count: u64,
    pub advisories_count: u64,
}

/// Per-source sync metadata row in `catalog.g<N>.db::sync_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStateRecord {
    pub source_id: String,
    pub source_kind: String,
    pub path_or_uri: String,
    pub mtime_ns: i64,
    pub file_size: i64,
    pub blake3_hex: String,
    pub etag: Option<String>,
    pub locale_tag: String,
    pub item_count: i64,
    pub last_synced_at: i64,
    pub status: String,
    pub error_msg: Option<String>,
}

/// Result returned when [`CatalogBuilder::finish`] atomically activates a new catalog generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSwapReport {
    pub generation: u64,
    pub db_path: PathBuf,
    pub current_symlink: PathBuf,
    pub gc_removed_generations: Vec<u64>,
}

/// Fine-grained multi-step transaction checkpoint row (`state.db::tx_steps`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxStepRecord {
    pub step_id: i64,
    pub tx_id: String,
    pub seq: i64,
    pub step_kind: String,
    pub state: String,
    pub checkpoint_json: Option<String>,
    pub updated_at: i64,
}

/// Two-step reboot coordination row (`state.db::boot_coordination`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootCoordinationRecord {
    pub coord_id: String,
    pub step_order: i64,
    pub backend_id: String,
    pub expected_state: String,
    pub boot_id: String,
    pub status: String,
    pub created_at: i64,
}

/// Tracked Flatpak rollback auto-mask row (`state.db::auto_masks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoMaskRecord {
    pub id: i64,
    pub backend_id: String,
    pub app_id: String,
    pub pinned_commit: String,
    pub blocked_version: String,
    pub created_at: i64,
}

/// User preference / pin / skip / soak row (`state.db::user_pins`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPinRecord {
    pub pin_id: i64,
    pub target_kind: String,
    pub target_key: String,
    pub pref_kind: String,
    pub pref_value: String,
    pub reason: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

/// Disk-cached media asset row (`state.db::media_cache`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCacheEntry {
    pub cache_key: String,
    pub url: String,
    pub app_id_hint: Option<String>,
    pub media_kind: String,
    pub rel_path: String,
    pub mime_type: String,
    pub width: i64,
    pub height: i64,
    pub scale_factor: i64,
    pub bytes_on_disk: i64,
    pub etag: Option<String>,
    pub last_accessed_at: i64,
    pub created_at: i64,
    pub pin_count: i64,
    pub http_status: i64,
    pub negative_expires_at: i64,
}

/// Reversible desktop coexistence backup row (`state.db::coexistence_backup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoexistenceBackup {
    pub key: String,
    pub orig_value: String,
    pub saved_at: i64,
}

/// Optional explicit search document override for [`CatalogBuilder::insert_search_doc`].
#[derive(Debug, Clone)]
pub struct SearchDocInput<'a> {
    pub app_id: i64,
    pub name_text: &'a str,
    pub bin_text: &'a str,
    pub pkg_text: &'a str,
    pub summary_text: &'a str,
    pub keywords_text: &'a str,
    pub categories_text: &'a str,
    pub desc_text: &'a str,
}

const CATALOG_SCHEMA_SQL: &str = r#"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE apps (
    app_id              INTEGER PRIMARY KEY,
    canonical_id        TEXT NOT NULL UNIQUE,
    app_kind            TEXT NOT NULL CHECK (app_kind IN (
                            'desktop','console','cli_curated','cli_tool','addon',
                            'font','inputmethod','shell_extension','runtime','library','meta_group')),
    display_name        TEXT NOT NULL,
    name_norm           TEXT NOT NULL,
    name_en             TEXT NOT NULL,
    summary             TEXT NOT NULL DEFAULT '',
    summary_en          TEXT NOT NULL DEFAULT '',
    description_md      TEXT,
    developer_name      TEXT,
    homepage_url        TEXT,
    vcs_url             TEXT,
    bugtracker_url      TEXT,
    license_spdx        TEXT,
    is_foss             INTEGER NOT NULL DEFAULT 1 CHECK (is_foss IN (0,1)),
    trust_tier          INTEGER NOT NULL DEFAULT 3 CHECK (trust_tier BETWEEN 1 AND 5),
    is_verified         INTEGER NOT NULL DEFAULT 0 CHECK (is_verified IN (0,1)),
    verify_method       TEXT,
    verify_detail       TEXT,
    source_mask         INTEGER NOT NULL DEFAULT 0,
    installed_mask      INTEGER NOT NULL DEFAULT 0,
    has_update          INTEGER NOT NULL DEFAULT 0 CHECK (has_update IN (0,1)),
    has_security_update INTEGER NOT NULL DEFAULT 0 CHECK (has_security_update IN (0,1)),
    icon_local_path     TEXT,
    icon_remote_url     TEXT,
    accent_color_hex    TEXT,
    screenshots_json    TEXT,
    categories_pipe     TEXT NOT NULL DEFAULT '',
    oars_rating_json    TEXT,
    popularity_score    REAL NOT NULL DEFAULT 0.0,
    desktop_id          TEXT,
    aliases_pipe        TEXT NOT NULL DEFAULT '',
    updated_at          INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX idx_apps_name_norm ON apps(name_norm);
CREATE INDEX idx_apps_kind ON apps(app_kind);
CREATE INDEX idx_apps_installed ON apps(installed_mask) WHERE installed_mask != 0;
CREATE INDEX idx_apps_update ON apps(has_update) WHERE has_update = 1;
CREATE INDEX idx_apps_popularity ON apps(popularity_score DESC);

CREATE TABLE packages (
    package_id      INTEGER PRIMARY KEY,
    app_id          INTEGER NOT NULL REFERENCES apps(app_id) ON DELETE CASCADE,
    source_kind     TEXT NOT NULL CHECK (source_kind IN ('rpm','flatpak','rpm_ostree','bootc','homebrew','distrobox','appimage')),
    origin          TEXT NOT NULL,
    pkg_name        TEXT NOT NULL,
    pkg_name_norm   TEXT NOT NULL,
    arch            TEXT NOT NULL,
    scope           TEXT NOT NULL DEFAULT 'system' CHECK (scope IN ('system','user')),
    branch          TEXT NOT NULL DEFAULT '',
    ref_string      TEXT NOT NULL DEFAULT '',
    is_installed    INTEGER NOT NULL DEFAULT 0 CHECK (is_installed IN (0,1)),
    installed_evr   TEXT,
    available_evr   TEXT,
    has_update      INTEGER NOT NULL DEFAULT 0 CHECK (has_update IN (0,1)),
    install_reason  TEXT NOT NULL DEFAULT 'unknown',
    download_bytes  INTEGER NOT NULL DEFAULT 0,
    install_bytes   INTEGER NOT NULL DEFAULT 0,
    license_spdx    TEXT,
    summary         TEXT NOT NULL DEFAULT '',
    homepage_url    TEXT,
    source_rpm      TEXT,
    comps_group     TEXT,
    flatpak_runtime TEXT,
    flatpak_eol     TEXT,
    build_time      INTEGER NOT NULL DEFAULT 0,
    install_time    INTEGER NOT NULL DEFAULT 0,
    provenance_json TEXT,
    UNIQUE (source_kind, origin, pkg_name, arch, scope, branch)
) STRICT;

CREATE INDEX idx_packages_app_id ON packages(app_id);
CREATE INDEX idx_packages_pkg_name_norm ON packages(pkg_name_norm);
CREATE INDEX idx_packages_installed ON packages(is_installed) WHERE is_installed = 1;
CREATE INDEX idx_packages_origin ON packages(origin);

CREATE TABLE binaries (
    bin_id        INTEGER PRIMARY KEY,
    bin_name      TEXT NOT NULL,
    bin_name_norm TEXT NOT NULL,
    full_path     TEXT NOT NULL,
    package_id    INTEGER NOT NULL REFERENCES packages(package_id) ON DELETE CASCADE,
    app_id        INTEGER NOT NULL REFERENCES apps(app_id) ON DELETE CASCADE,
    is_primary    INTEGER NOT NULL DEFAULT 0 CHECK (is_primary IN (0,1)),
    UNIQUE (bin_name, package_id)
) STRICT;

CREATE INDEX idx_binaries_name_norm ON binaries(bin_name_norm);
CREATE INDEX idx_binaries_app_id ON binaries(app_id);
CREATE INDEX idx_binaries_package_id ON binaries(package_id);

CREATE TABLE app_permissions (
    perm_id       INTEGER PRIMARY KEY,
    app_id        INTEGER NOT NULL REFERENCES apps(app_id) ON DELETE CASCADE,
    package_id    INTEGER REFERENCES packages(package_id) ON DELETE CASCADE,
    perm_category TEXT NOT NULL,
    perm_target   TEXT NOT NULL,
    access_mode   TEXT NOT NULL DEFAULT 'allow',
    risk_tier     TEXT NOT NULL CHECK (risk_tier IN ('safe','moderate','elevated','escape','host')),
    is_overridden INTEGER NOT NULL DEFAULT 0 CHECK (is_overridden IN (0,1)),
    source        TEXT NOT NULL CHECK (source IN ('static_manifest','flatpak_override','portal_runtime','rpm_unsandboxed')),
    UNIQUE (package_id, perm_category, perm_target, source)
) STRICT;

CREATE INDEX idx_app_permissions_app_id ON app_permissions(app_id);

CREATE TABLE app_anti_features (
    af_id        INTEGER PRIMARY KEY,
    app_id       INTEGER NOT NULL REFERENCES apps(app_id) ON DELETE CASCADE,
    package_id   INTEGER REFERENCES packages(package_id) ON DELETE CASCADE,
    code         TEXT NOT NULL,
    severity     TEXT NOT NULL CHECK (severity IN ('info','warn','high')),
    evidence_url TEXT,
    detail       TEXT NOT NULL DEFAULT '',
    detected_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_app_anti_features_app_id ON app_anti_features(app_id);

CREATE TABLE advisories (
    advisory_id   TEXT PRIMARY KEY,
    advisory_type TEXT NOT NULL CHECK (advisory_type IN ('security','bugfix','enhancement','newpackage')),
    severity      TEXT NOT NULL CHECK (severity IN ('critical','important','moderate','low','none')),
    title         TEXT NOT NULL,
    description   TEXT NOT NULL DEFAULT '',
    issued_at     INTEGER NOT NULL DEFAULT 0,
    cve_ids_json  TEXT NOT NULL DEFAULT '[]',
    bz_ids_json   TEXT NOT NULL DEFAULT '[]',
    bodhi_url     TEXT
) STRICT, WITHOUT ROWID;

CREATE TABLE advisory_packages (
    advisory_id       TEXT NOT NULL REFERENCES advisories(advisory_id) ON DELETE CASCADE,
    pkg_name          TEXT NOT NULL,
    arch              TEXT NOT NULL,
    fixed_evr         TEXT NOT NULL,
    affects_installed INTEGER NOT NULL DEFAULT 0 CHECK (affects_installed IN (0,1)),
    PRIMARY KEY (advisory_id, pkg_name, arch)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_advisory_packages_pkg ON advisory_packages(pkg_name);

CREATE TABLE search_docs (
    app_id          INTEGER PRIMARY KEY REFERENCES apps(app_id) ON DELETE CASCADE,
    name_text       TEXT NOT NULL,
    bin_text        TEXT NOT NULL DEFAULT '',
    pkg_text        TEXT NOT NULL DEFAULT '',
    summary_text    TEXT NOT NULL DEFAULT '',
    keywords_text   TEXT NOT NULL DEFAULT '',
    categories_text TEXT NOT NULL DEFAULT '',
    desc_text       TEXT NOT NULL DEFAULT ''
) STRICT;

CREATE VIRTUAL TABLE fts_main USING fts5(
    name_text, bin_text, pkg_text, summary_text, keywords_text, categories_text, desc_text,
    content='search_docs', content_rowid='app_id',
    tokenize="unicode61 remove_diacritics 2 tokenchars '+#'", prefix='2 3'
);

CREATE TABLE search_short_docs (
    app_id     INTEGER PRIMARY KEY REFERENCES apps(app_id) ON DELETE CASCADE,
    ident_text TEXT NOT NULL
) STRICT;

CREATE VIRTUAL TABLE fts_short_tri USING fts5(
    ident_text, content='search_short_docs', content_rowid='app_id',
    tokenize='trigram case_sensitive 0 remove_diacritics 1'
);

CREATE TABLE sync_state (
    source_id      TEXT PRIMARY KEY,
    source_kind    TEXT NOT NULL,
    path_or_uri    TEXT NOT NULL,
    mtime_ns       INTEGER NOT NULL DEFAULT 0,
    file_size      INTEGER NOT NULL DEFAULT 0,
    blake3_hex     TEXT NOT NULL DEFAULT '',
    etag           TEXT,
    locale_tag     TEXT NOT NULL DEFAULT 'C',
    item_count     INTEGER NOT NULL DEFAULT 0,
    last_synced_at INTEGER NOT NULL DEFAULT 0,
    status         TEXT NOT NULL DEFAULT 'ok',
    error_msg      TEXT
) STRICT, WITHOUT ROWID;

CREATE TABLE home_cache (
    section_key  TEXT NOT NULL,
    locale_tag   TEXT NOT NULL,
    rank_order   INTEGER NOT NULL,
    app_id       INTEGER REFERENCES apps(app_id) ON DELETE CASCADE,
    payload_json TEXT NOT NULL,
    generated_at INTEGER NOT NULL,
    PRIMARY KEY (section_key, locale_tag, rank_order)
) STRICT, WITHOUT ROWID;
"#;

const STATE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS state_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS tx_journal (
    tx_id              TEXT PRIMARY KEY,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    priority           INTEGER NOT NULL DEFAULT 20,
    state              TEXT NOT NULL,
    phase_cancellable  INTEGER NOT NULL DEFAULT 1,
    backend            TEXT NOT NULL,
    operation          TEXT NOT NULL,
    scope              TEXT NOT NULL DEFAULT 'system',
    lane               TEXT NOT NULL DEFAULT 'live',
    targets_json       TEXT NOT NULL,
    resolved_plan_json TEXT,
    pre_snapshot_ref   TEXT,
    progress_pct       REAL NOT NULL DEFAULT 0.0,
    bytes_done         INTEGER NOT NULL DEFAULT 0,
    bytes_total        INTEGER NOT NULL DEFAULT 0,
    retry_count        INTEGER NOT NULL DEFAULT 0,
    error_code         TEXT,
    error_detail       TEXT,
    boot_id            TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS idx_tx_journal_state_prio ON tx_journal(state, priority, created_at);

CREATE TABLE IF NOT EXISTS tx_steps (
    step_id         INTEGER PRIMARY KEY AUTOINCREMENT,
    tx_id           TEXT NOT NULL REFERENCES tx_journal(tx_id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    step_kind       TEXT NOT NULL,
    state           TEXT NOT NULL,
    checkpoint_json TEXT,
    updated_at      INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_tx_steps_tx_id ON tx_steps(tx_id, seq);

CREATE TABLE IF NOT EXISTS boot_coordination (
    coord_id       TEXT PRIMARY KEY,
    step_order     INTEGER NOT NULL,
    backend_id     TEXT NOT NULL,
    expected_state TEXT NOT NULL,
    boot_id        TEXT NOT NULL,
    status         TEXT NOT NULL,
    created_at     INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS auto_masks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    backend_id      TEXT NOT NULL,
    app_id          TEXT NOT NULL,
    pinned_commit   TEXT NOT NULL,
    blocked_version TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    UNIQUE (backend_id, app_id)
) STRICT;

CREATE TABLE IF NOT EXISTS user_pins (
    pin_id      INTEGER PRIMARY KEY,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('app','package','source','repo')),
    target_key  TEXT NOT NULL,
    pref_kind   TEXT NOT NULL CHECK (pref_kind IN ('pin_version','skip_update','prefer_source','prefer_scope','hide_app','favorite','soak_days','auto_update_opt')),
    pref_value  TEXT NOT NULL,
    reason      TEXT NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER,
    UNIQUE (target_kind, target_key, pref_kind)
) STRICT;

CREATE TABLE IF NOT EXISTS media_cache (
    cache_key           TEXT PRIMARY KEY,
    url                 TEXT NOT NULL,
    app_id_hint         TEXT,
    media_kind          TEXT NOT NULL CHECK (media_kind IN ('icon','screenshot','banner')),
    rel_path            TEXT NOT NULL UNIQUE,
    mime_type           TEXT NOT NULL CHECK (mime_type IN ('image/webp','image/png','image/svg+xml')),
    width               INTEGER NOT NULL,
    height              INTEGER NOT NULL,
    scale_factor        INTEGER NOT NULL DEFAULT 1,
    bytes_on_disk       INTEGER NOT NULL CHECK (bytes_on_disk >= 0),
    etag                TEXT,
    last_accessed_at    INTEGER NOT NULL,
    created_at          INTEGER NOT NULL,
    pin_count           INTEGER NOT NULL DEFAULT 0,
    http_status         INTEGER NOT NULL DEFAULT 200,
    negative_expires_at INTEGER NOT NULL DEFAULT 0
) STRICT, WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS idx_media_cache_lru ON media_cache(pin_count, last_accessed_at);

CREATE TABLE IF NOT EXISTS coexistence_backup (
    key        TEXT PRIMARY KEY,
    orig_value TEXT NOT NULL,
    saved_at   INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
"#;

/// Read-only connection to the active generation-swapped `catalog.current` SQLite database.
///
/// Holds a shared advisory flock (`LOCK_SH`) on `catalog.g<N>.use` for its lifetime so
/// background [`CatalogBuilder`] generation swaps never unlink an in-use database file.
pub struct CatalogDb {
    conn: Connection,
    db_path: PathBuf,
    generation: Option<u64>,
    _use_lock: Option<File>,
}

impl CatalogDb {
    /// Open the active catalog pointed to by `paths.catalog_current()`.
    pub fn open_current(paths: &BorealPaths) -> Result<Self, DbError> {
        let symlink = paths.catalog_current();
        if !symlink.exists() {
            return Err(DbError::CatalogNotFound(symlink));
        }

        let resolved = match std::fs::read_link(&symlink) {
            Ok(target) if target.is_relative() => paths.cache_dir.join(target),
            Ok(target) => target,
            Err(_) => symlink,
        };

        let generation = parse_generation_from_path(&resolved);
        let use_lock = generation.and_then(|gen_num| {
            let lock_path = paths.catalog_use_lock(gen_num);
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .ok()?;
            flock(&f, FlockOperation::LockShared).ok()?;
            Some(f)
        });

        Self::open_internal(resolved, generation, use_lock)
    }

    /// Open a specific catalog database path read-only (primarily for tests or offline tools).
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref().to_path_buf();
        if !path.exists() {
            return Err(DbError::CatalogNotFound(path));
        }
        let generation = parse_generation_from_path(&path);
        Self::open_internal(path, generation, None)
    }

    fn open_internal(
        db_path: PathBuf,
        generation: Option<u64>,
        use_lock: Option<File>,
    ) -> Result<Self, DbError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&db_path, flags)?;
        conn.execute_batch(
            "PRAGMA query_only = ON;
             PRAGMA trusted_schema = OFF;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 33554432;
             PRAGMA cache_size = -8000;
             PRAGMA busy_timeout = 2000;
             PRAGMA threads = 2;",
        )?;

        Ok(Self {
            conn,
            db_path,
            generation,
            _use_lock: use_lock,
        })
    }

    /// Return a thread-safe `sqlite3_interrupt()` handle for cancelling superseded search queries.
    pub fn interrupt_handle(&self) -> InterruptHandle {
        self.conn.get_interrupt_handle()
    }

    /// Borrow the underlying read-only `rusqlite::Connection` (`query_only = ON`).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Active catalog generation number if known.
    pub fn generation(&self) -> Option<u64> {
        self.generation
    }

    /// Path of the opened generation file.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, DbError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn get_app_by_canonical_id(
        &self,
        canonical_id: &str,
    ) -> Result<Option<AppRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                &format!("{SELECT_APP_SQL} WHERE a.canonical_id = ?1"),
                params![canonical_id],
                row_to_app_record,
            )
            .optional()?)
    }

    pub fn get_app_by_id(&self, app_id: i64) -> Result<Option<AppRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                &format!("{SELECT_APP_SQL} WHERE a.app_id = ?1"),
                params![app_id],
                row_to_app_record,
            )
            .optional()?)
    }

    pub fn get_packages_for_app(&self, app_id: i64) -> Result<Vec<PackageRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT package_id, app_id, source_kind, origin, pkg_name, pkg_name_norm, arch, scope,
                    branch, ref_string, is_installed, installed_evr, available_evr, has_update,
                    install_reason, download_bytes, install_bytes, license_spdx, summary,
                    homepage_url, source_rpm, comps_group, flatpak_runtime, flatpak_eol,
                    build_time, install_time, provenance_json
             FROM packages
             WHERE app_id = ?1
             ORDER BY is_installed DESC, source_kind ASC, origin ASC, pkg_name ASC",
        )?;
        let rows = stmt.query_map(params![app_id], row_to_package_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_binaries_for_app(&self, app_id: i64) -> Result<Vec<BinaryRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT bin_name, full_path, MIN(package_id) AS package_id, app_id,
                    MAX(is_primary) AS is_primary
             FROM binaries
             WHERE app_id = ?1
             GROUP BY app_id, bin_name, full_path
             ORDER BY MAX(is_primary) DESC, bin_name ASC, full_path ASC",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok(BinaryRecord {
                bin_name: r.get(0)?,
                full_path: r.get(1)?,
                package_id: r.get(2)?,
                app_id: r.get(3)?,
                is_primary: r.get::<_, i64>(4)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_permissions_for_app(&self, app_id: i64) -> Result<Vec<PermissionEntry>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT perm_category, perm_target, access_mode, risk_tier, is_overridden, source
             FROM app_permissions
             WHERE app_id = ?1
             ORDER BY perm_category ASC, perm_target ASC",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok(PermissionEntry {
                perm_category: r.get(0)?,
                perm_target: r.get(1)?,
                access_mode: r.get(2)?,
                risk_tier: r.get(3)?,
                is_overridden: r.get::<_, i64>(4)? != 0,
                source: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_anti_features_for_app(&self, app_id: i64) -> Result<Vec<AntiFeature>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT code, severity, evidence_url, detail
             FROM app_anti_features
             WHERE app_id = ?1
             ORDER BY CASE severity WHEN 'high' THEN 0 WHEN 'warn' THEN 1 ELSE 2 END, code ASC",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok(AntiFeature {
                code: r.get(0)?,
                severity: r.get(1)?,
                evidence_url: r.get(2)?,
                detail: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_installed_apps(&self) -> Result<Vec<AppRecord>, DbError> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT_APP_SQL} WHERE a.installed_mask != 0 ORDER BY a.display_name COLLATE NOCASE ASC"
        ))?;
        let rows = stmt.query_map([], row_to_app_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_updatable_apps(&self) -> Result<Vec<AppRecord>, DbError> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT_APP_SQL} WHERE a.has_update = 1
             ORDER BY a.has_security_update DESC, a.display_name COLLATE NOCASE ASC"
        ))?;
        let rows = stmt.query_map([], row_to_app_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_advisories(&self, installed_only: bool) -> Result<Vec<AdvisoryRecord>, DbError> {
        let sql = if installed_only {
            "SELECT DISTINCT a.advisory_id, a.advisory_type, a.severity, a.title, a.description,
                             a.issued_at, a.cve_ids_json, a.bz_ids_json, a.bodhi_url
             FROM advisories a
             JOIN advisory_packages ap ON ap.advisory_id = a.advisory_id
             WHERE ap.affects_installed = 1
             ORDER BY a.issued_at DESC, a.advisory_id ASC"
        } else {
            "SELECT advisory_id, advisory_type, severity, title, description,
                    issued_at, cve_ids_json, bz_ids_json, bodhi_url
             FROM advisories
             ORDER BY issued_at DESC, advisory_id ASC"
        };

        let mut stmt = self.conn.prepare(sql)?;
        let mut pkg_stmt = self.conn.prepare(
            "SELECT pkg_name, arch, fixed_evr, affects_installed
             FROM advisory_packages
             WHERE advisory_id = ?1
             ORDER BY pkg_name ASC, arch ASC",
        )?;

        let adv_rows = stmt.query_map([], |r| {
            let advisory_id: String = r.get(0)?;
            let cve_json: String = r.get(6)?;
            let bz_json: String = r.get(7)?;
            Ok((
                advisory_id,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                cve_json,
                bz_json,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in adv_rows {
            let (
                id,
                adv_type,
                severity,
                title,
                description,
                issued_at,
                cve_json,
                bz_json,
                bodhi_url,
            ) = row?;
            let pkg_rows = pkg_stmt.query_map(params![&id], |pr| {
                Ok(AdvisoryPackage {
                    pkg_name: pr.get(0)?,
                    arch: pr.get(1)?,
                    fixed_evr: pr.get(2)?,
                    affects_installed: pr.get::<_, i64>(3)? != 0,
                })
            })?;
            let mut packages = Vec::new();
            for p in pkg_rows {
                packages.push(p?);
            }
            let cve_ids: Vec<String> = serde_json::from_str(&cve_json).unwrap_or_default();
            let bz_ids: Vec<String> = serde_json::from_str(&bz_json).unwrap_or_default();
            out.push(AdvisoryRecord {
                advisory_id: id,
                advisory_type: adv_type,
                severity,
                title,
                description,
                issued_at,
                cve_ids,
                bz_ids,
                bodhi_url,
                packages,
            });
        }
        Ok(out)
    }

    pub fn get_home_section(
        &self,
        section_key: &str,
        locale_tag: &str,
    ) -> Result<Vec<HomeCardDto>, DbError> {
        let fetch = |loc: &str| -> Result<Vec<HomeCardDto>, DbError> {
            let mut stmt = self.conn.prepare(
                "SELECT h.payload_json, COALESCE(a.categories_pipe, '')
                 FROM home_cache h
                 LEFT JOIN apps a ON a.app_id = h.app_id
                 WHERE h.section_key = ?1 AND h.locale_tag = ?2
                 ORDER BY h.rank_order ASC",
            )?;
            let rows = stmt.query_map(params![section_key, loc], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (raw, cat_pipe) = r?;
                let mut card: HomeCardDto = serde_json::from_str(&raw)?;
                if card.categories.is_empty() && !cat_pipe.is_empty() {
                    card.categories = decode_pipe_list(&cat_pipe);
                }
                out.push(card);
            }
            Ok(out)
        };

        let cards = fetch(locale_tag)?;
        if cards.is_empty() && locale_tag != "C" {
            fetch("C")
        } else {
            Ok(cards)
        }
    }

    /// Counted browse buckets paired with up to 4 curated preview apps each.
    /// Avoids repeating the same multi-category app across multiple buckets when
    /// distinct category-specific apps are available.
    pub fn list_category_showcases(
        &self,
        include_libraries: bool,
    ) -> Result<Vec<CategoryShowcase>, DbError> {
        use crate::search::{CATEGORY_BUCKETS, bucket_ids_for_app};
        use std::collections::{HashMap, HashSet};

        #[derive(Clone)]
        struct Candidate {
            canonical_id: String,
            display_name: String,
            icon_local_path: Option<String>,
            app_kind: AppKind,
            icon_on_disk: bool,
            bucket_span: usize,
            installed: bool,
            verified: bool,
            popularity: f64,
        }

        let kind_clause = if include_libraries {
            ""
        } else {
            "WHERE app_kind NOT IN ('library','runtime')"
        };
        let sql = format!(
            "SELECT canonical_id, display_name, app_kind, categories_pipe, icon_local_path,
                    installed_mask, is_verified, popularity_score
             FROM apps {kind_clause}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, f64>(7)?,
            ))
        })?;

        let mut counts: HashMap<&'static str, i64> = HashMap::new();
        let mut candidates_by_bucket: HashMap<&'static str, Vec<Candidate>> = HashMap::new();

        for row in rows {
            let (
                canonical_id,
                display_name,
                kind_s,
                pipe,
                icon_path,
                installed_mask,
                is_verified,
                popularity,
            ) = row?;
            if pipe.trim().is_empty() {
                continue;
            }
            let kind = AppKind::parse_str(&kind_s);
            let categories = decode_pipe_list(&pipe);
            let bucket_ids = bucket_ids_for_app(&categories, kind, include_libraries);
            if bucket_ids.is_empty() {
                continue;
            }

            let span = bucket_ids.len();
            for &id in &bucket_ids {
                *counts.entry(id).or_insert(0) += 1;
            }

            let has_icon_path = icon_path.as_deref().is_some_and(|p| !p.trim().is_empty());
            if !has_icon_path && kind != AppKind::Font {
                continue;
            }

            let icon_on_disk = icon_path.as_deref().is_some_and(|p| Path::new(p).is_file());
            let cand = Candidate {
                canonical_id,
                display_name,
                icon_local_path: icon_path,
                app_kind: kind,
                icon_on_disk,
                bucket_span: span,
                installed: installed_mask != 0,
                verified: is_verified != 0,
                popularity,
            };

            for &id in &bucket_ids {
                candidates_by_bucket
                    .entry(id)
                    .or_default()
                    .push(cand.clone());
            }
        }

        let mut used_ids: HashSet<String> = HashSet::new();
        let mut out = Vec::new();

        for bucket in CATEGORY_BUCKETS {
            let count = counts.get(bucket.id).copied().unwrap_or(0);
            if count <= 0 {
                continue;
            }
            let mut list = candidates_by_bucket.remove(bucket.id).unwrap_or_default();
            // Sort by: real icon on disk > desktop app > lower bucket spam > installed > verified > popularity.
            list.sort_by(|a, b| {
                b.icon_on_disk
                    .cmp(&a.icon_on_disk)
                    .then_with(|| {
                        (b.app_kind == AppKind::Desktop).cmp(&(a.app_kind == AppKind::Desktop))
                    })
                    .then_with(|| a.bucket_span.cmp(&b.bucket_span))
                    .then_with(|| b.installed.cmp(&a.installed))
                    .then_with(|| b.verified.cmp(&a.verified))
                    .then_with(|| {
                        b.popularity
                            .partial_cmp(&a.popularity)
                            .unwrap_or(Ordering::Equal)
                    })
            });

            let mut previews: Vec<CategoryAppPreview> = Vec::with_capacity(4);
            // Pass 1: unique preview apps across categories
            for c in &list {
                if previews.len() >= 4 {
                    break;
                }
                if !used_ids.contains(&c.canonical_id) {
                    used_ids.insert(c.canonical_id.clone());
                    previews.push(CategoryAppPreview {
                        canonical_id: c.canonical_id.clone(),
                        display_name: c.display_name.clone(),
                        icon_local_path: c.icon_local_path.clone(),
                        app_kind: c.app_kind,
                    });
                }
            }
            // Pass 2: fill up to 4 if needed
            if previews.len() < 4 {
                for c in &list {
                    if previews.len() >= 4 {
                        break;
                    }
                    if !previews.iter().any(|p| p.canonical_id == c.canonical_id) {
                        previews.push(CategoryAppPreview {
                            canonical_id: c.canonical_id.clone(),
                            display_name: c.display_name.clone(),
                            icon_local_path: c.icon_local_path.clone(),
                            app_kind: c.app_kind,
                        });
                    }
                }
            }

            out.push(CategoryShowcase {
                id: bucket.id.to_string(),
                label: bucket.label.to_string(),
                count,
                previews,
            });
        }

        Ok(out)
    }

    /// Counted browse buckets over the live catalog (desktop/CLI/add-on rows only;
    /// library and runtime rows are excluded unless `include_libraries`).
    /// Returns `(bucket_id, label, count)` in taxonomy display order, skipping empty buckets.
    pub fn list_category_buckets(
        &self,
        include_libraries: bool,
    ) -> Result<Vec<(String, String, i64)>, DbError> {
        use crate::search::{CATEGORY_BUCKETS, bucket_ids_for_app};
        use std::collections::HashMap;

        let kind_clause = if include_libraries {
            ""
        } else {
            "WHERE app_kind NOT IN ('library','runtime')"
        };
        let sql = format!("SELECT app_kind, categories_pipe FROM apps {kind_clause}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;

        let mut counts: HashMap<&'static str, i64> = HashMap::new();
        for row in rows {
            let (kind_s, pipe) = row?;
            if pipe.trim().is_empty() {
                continue;
            }
            let kind = crate::model::AppKind::parse_str(&kind_s);
            let categories = decode_pipe_list(&pipe);
            for id in bucket_ids_for_app(&categories, kind, include_libraries) {
                *counts.entry(id).or_insert(0) += 1;
            }
        }

        Ok(CATEGORY_BUCKETS
            .iter()
            .filter_map(|bucket| {
                let count = counts.get(bucket.id).copied().unwrap_or(0);
                (count > 0).then(|| (bucket.id.to_string(), bucket.label.to_string(), count))
            })
            .collect())
    }

    pub fn get_sync_state(&self, source_id: &str) -> Result<Option<SyncStateRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT source_id, source_kind, path_or_uri, mtime_ns, file_size, blake3_hex,
                        etag, locale_tag, item_count, last_synced_at, status, error_msg
                 FROM sync_state WHERE source_id = ?1",
                params![source_id],
                row_to_sync_state,
            )
            .optional()?)
    }

    pub fn list_sync_states(&self) -> Result<Vec<SyncStateRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT source_id, source_kind, path_or_uri, mtime_ns, file_size, blake3_hex,
                    etag, locale_tag, item_count, last_synced_at, status, error_msg
             FROM sync_state ORDER BY source_id ASC",
        )?;
        let rows = stmt.query_map([], row_to_sync_state)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn catalog_stats(&self) -> Result<CatalogStats, DbError> {
        let apps_count: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM apps", [], |r| r.get(0))?;
        let packages_count: u64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM packages", [], |r| r.get(0))?;
        let binaries_count: u64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM binaries", [], |r| r.get(0))?;
        let installed_apps_count: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM apps WHERE installed_mask != 0
             AND app_kind NOT IN ('runtime','library')",
            [],
            |r| r.get(0),
        )?;
        let updatable_apps_count: u64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM apps WHERE has_update = 1", [], |r| {
                    r.get(0)
                })?;
        let security_updates_count: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM apps WHERE has_security_update = 1",
            [],
            |r| r.get(0),
        )?;
        let advisories_count: u64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM advisories", [], |r| r.get(0))?;

        Ok(CatalogStats {
            generation: self.generation,
            schema_version: self.get_meta("schema_version")?,
            apps_count,
            packages_count,
            binaries_count,
            installed_apps_count,
            updatable_apps_count,
            security_updates_count,
            advisories_count,
        })
    }
}

struct StagedConn(Option<Connection>);

impl Deref for StagedConn {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.0.as_ref().expect("staged catalog connection active")
    }
}

impl DerefMut for StagedConn {
    fn deref_mut(&mut self) -> &mut Connection {
        self.0.as_mut().expect("staged catalog connection active")
    }
}

/// Bulk-staging builder that writes a fresh `catalog.g<N>.db`, populates/optimizes FTS5,
/// runs `ANALYZE`, checkpoints WAL, atomically swaps `catalog.current`, and safely GCs old gens.
pub struct CatalogBuilder {
    conn: StagedConn,
    paths: BorealPaths,
    generation: u64,
    db_path: PathBuf,
    finished: bool,
    _sync_lock: File,
}

impl Drop for CatalogBuilder {
    fn drop(&mut self) {
        if !self.finished {
            // Release connection first, then remove uncommitted staging file without touching catalog.current.
            self.conn.0.take();
            remove_db_family(&self.db_path);
        }
    }
}

impl CatalogBuilder {
    /// Start building the next catalog generation under an exclusive `sync.lock`.
    pub fn begin(paths: &BorealPaths) -> Result<Self, DbError> {
        paths.ensure_dirs()?;

        let sync_lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(paths.sync_lock())?;
        flock(&sync_lock, FlockOperation::LockExclusive).map_err(std::io::Error::from)?;

        let next_gen = discover_max_generation(paths)? + 1;
        let db_path = paths.catalog_gen(next_gen);

        // Clean any leftover partial files from a previously crashed sync of the same gen number.
        remove_db_family(&db_path);

        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA page_size = 4096;
             PRAGMA journal_mode = OFF;
             PRAGMA synchronous = OFF;
             PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA cache_size = -48000;
             PRAGMA temp_store = MEMORY;
             PRAGMA foreign_keys = ON;",
        )?;
        conn.execute_batch(CATALOG_SCHEMA_SQL)?;

        let mut builder = Self {
            conn: StagedConn(Some(conn)),
            paths: paths.clone(),
            generation: next_gen,
            db_path,
            finished: false,
            _sync_lock: sync_lock,
        };
        builder.set_meta("schema_version", CATALOG_SCHEMA_VERSION)?;
        builder.set_meta("generation", &next_gen.to_string())?;
        Ok(builder)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn set_meta(&mut self, key: &str, value: &str) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Insert an [`AppRecord`] and return its assigned `app_id`.
    /// Also seeds `search_docs` with the app's keywords so [`Self::finish`] preserves them.
    pub fn insert_app(&mut self, app: &AppRecord) -> Result<i64, DbError> {
        let name_norm = if app.name_norm.is_empty() {
            normalize_search_key(&app.display_name)
        } else {
            app.name_norm.clone()
        };
        let name_en = if app.name_en.is_empty() {
            app.display_name.clone()
        } else {
            app.name_en.clone()
        };
        let summary_en = if app.summary_en.is_empty() {
            app.summary.clone()
        } else {
            app.summary_en.clone()
        };
        let screenshots_json = if app.screenshots.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&app.screenshots)?)
        };
        let categories_pipe = encode_pipe_list(&app.categories);
        let aliases_pipe = encode_pipe_list(&app.aliases);

        let app_id = if app.app_id > 0 {
            self.conn.execute(
                "INSERT INTO apps (
                    app_id, canonical_id, app_kind, display_name, name_norm, name_en,
                    summary, summary_en, description_md, developer_name, homepage_url,
                    vcs_url, bugtracker_url, license_spdx, is_foss, trust_tier, is_verified,
                    verify_method, verify_detail, source_mask, installed_mask, has_update,
                    has_security_update, icon_local_path, icon_remote_url, accent_color_hex,
                    screenshots_json, categories_pipe, oars_rating_json, popularity_score,
                    desktop_id, aliases_pipe, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30,
                    ?31, ?32, ?33
                )",
                params![
                    app.app_id,
                    app.canonical_id,
                    app.app_kind.as_str(),
                    app.display_name,
                    name_norm,
                    name_en,
                    app.summary,
                    summary_en,
                    app.description_md,
                    app.developer_name,
                    app.homepage_url,
                    app.vcs_url,
                    app.bugtracker_url,
                    app.license_spdx,
                    i64::from(app.is_foss),
                    app.trust_tier.as_i64(),
                    i64::from(app.is_verified),
                    app.verify_method,
                    app.verify_detail,
                    app.source_mask,
                    app.installed_mask,
                    i64::from(app.has_update),
                    i64::from(app.has_security_update),
                    app.icon_local_path,
                    app.icon_remote_url,
                    app.accent_color_hex,
                    screenshots_json,
                    categories_pipe,
                    app.oars_rating_json,
                    app.popularity_score,
                    app.desktop_id,
                    aliases_pipe,
                    app.updated_at,
                ],
            )?;
            app.app_id
        } else {
            self.conn.execute(
                "INSERT INTO apps (
                    canonical_id, app_kind, display_name, name_norm, name_en,
                    summary, summary_en, description_md, developer_name, homepage_url,
                    vcs_url, bugtracker_url, license_spdx, is_foss, trust_tier, is_verified,
                    verify_method, verify_detail, source_mask, installed_mask, has_update,
                    has_security_update, icon_local_path, icon_remote_url, accent_color_hex,
                    screenshots_json, categories_pipe, oars_rating_json, popularity_score,
                    desktop_id, aliases_pipe, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30,
                    ?31, ?32
                )",
                params![
                    app.canonical_id,
                    app.app_kind.as_str(),
                    app.display_name,
                    name_norm,
                    name_en,
                    app.summary,
                    summary_en,
                    app.description_md,
                    app.developer_name,
                    app.homepage_url,
                    app.vcs_url,
                    app.bugtracker_url,
                    app.license_spdx,
                    i64::from(app.is_foss),
                    app.trust_tier.as_i64(),
                    i64::from(app.is_verified),
                    app.verify_method,
                    app.verify_detail,
                    app.source_mask,
                    app.installed_mask,
                    i64::from(app.has_update),
                    i64::from(app.has_security_update),
                    app.icon_local_path,
                    app.icon_remote_url,
                    app.accent_color_hex,
                    screenshots_json,
                    categories_pipe,
                    app.oars_rating_json,
                    app.popularity_score,
                    app.desktop_id,
                    aliases_pipe,
                    app.updated_at,
                ],
            )?;
            self.conn.last_insert_rowid()
        };

        // Seed search_docs with keywords & initial text (enriched with bins/pkgs at finish()).
        let keywords_text = app.keywords.join(" | ");
        let categories_text = app.categories.join(" ");
        let desc_text = truncate_chars(app.description_md.as_deref().unwrap_or(""), 600);
        let name_text = if name_en != app.display_name {
            format!("{} {}", app.display_name, name_en)
        } else {
            app.display_name.clone()
        };
        let summary_text = if summary_en != app.summary {
            format!("{} {}", app.summary, summary_en)
        } else {
            app.summary.clone()
        };

        self.conn.execute(
            "INSERT INTO search_docs (
                app_id, name_text, bin_text, pkg_text, summary_text,
                keywords_text, categories_text, desc_text
             ) VALUES (?1, ?2, '', '', ?3, ?4, ?5, ?6)
             ON CONFLICT(app_id) DO UPDATE SET
                name_text = excluded.name_text,
                summary_text = excluded.summary_text,
                keywords_text = excluded.keywords_text,
                categories_text = excluded.categories_text,
                desc_text = excluded.desc_text",
            params![
                app_id,
                name_text,
                summary_text,
                keywords_text,
                categories_text,
                desc_text
            ],
        )?;

        Ok(app_id)
    }

    /// Insert a [`PackageRecord`] and return its assigned `package_id`.
    pub fn insert_package(&mut self, pkg: &PackageRecord) -> Result<i64, DbError> {
        let pkg_name_norm = if pkg.pkg_name_norm.is_empty() {
            normalize_search_key(&pkg.pkg_name)
        } else {
            pkg.pkg_name_norm.clone()
        };

        if pkg.package_id > 0 {
            self.conn.execute(
                "INSERT INTO packages (
                    package_id, app_id, source_kind, origin, pkg_name, pkg_name_norm, arch, scope,
                    branch, ref_string, is_installed, installed_evr, available_evr, has_update,
                    install_reason, download_bytes, install_bytes, license_spdx, summary,
                    homepage_url, source_rpm, comps_group, flatpak_runtime, flatpak_eol,
                    build_time, install_time, provenance_json
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27
                )",
                params![
                    pkg.package_id,
                    pkg.app_id,
                    pkg.source_kind.as_str(),
                    pkg.origin,
                    pkg.pkg_name,
                    pkg_name_norm,
                    pkg.arch,
                    pkg.scope.as_str(),
                    pkg.branch,
                    pkg.ref_string,
                    i64::from(pkg.is_installed),
                    pkg.installed_evr,
                    pkg.available_evr,
                    i64::from(pkg.has_update),
                    pkg.install_reason,
                    pkg.download_bytes,
                    pkg.install_bytes,
                    pkg.license_spdx,
                    pkg.summary,
                    pkg.homepage_url,
                    pkg.source_rpm,
                    pkg.comps_group,
                    pkg.flatpak_runtime,
                    pkg.flatpak_eol,
                    pkg.build_time,
                    pkg.install_time,
                    pkg.provenance_json,
                ],
            )?;
            Ok(pkg.package_id)
        } else {
            self.conn.execute(
                "INSERT INTO packages (
                    app_id, source_kind, origin, pkg_name, pkg_name_norm, arch, scope,
                    branch, ref_string, is_installed, installed_evr, available_evr, has_update,
                    install_reason, download_bytes, install_bytes, license_spdx, summary,
                    homepage_url, source_rpm, comps_group, flatpak_runtime, flatpak_eol,
                    build_time, install_time, provenance_json
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26
                )",
                params![
                    pkg.app_id,
                    pkg.source_kind.as_str(),
                    pkg.origin,
                    pkg.pkg_name,
                    pkg_name_norm,
                    pkg.arch,
                    pkg.scope.as_str(),
                    pkg.branch,
                    pkg.ref_string,
                    i64::from(pkg.is_installed),
                    pkg.installed_evr,
                    pkg.available_evr,
                    i64::from(pkg.has_update),
                    pkg.install_reason,
                    pkg.download_bytes,
                    pkg.install_bytes,
                    pkg.license_spdx,
                    pkg.summary,
                    pkg.homepage_url,
                    pkg.source_rpm,
                    pkg.comps_group,
                    pkg.flatpak_runtime,
                    pkg.flatpak_eol,
                    pkg.build_time,
                    pkg.install_time,
                    pkg.provenance_json,
                ],
            )?;
            Ok(self.conn.last_insert_rowid())
        }
    }

    pub fn insert_binary(&mut self, bin: &BinaryRecord) -> Result<i64, DbError> {
        let bin_name_norm = normalize_search_key(&bin.bin_name);
        self.conn.execute(
            "INSERT INTO binaries (bin_name, bin_name_norm, full_path, package_id, app_id, is_primary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(bin_name, package_id) DO UPDATE SET
                full_path = excluded.full_path,
                is_primary = MAX(binaries.is_primary, excluded.is_primary)",
            params![
                bin.bin_name,
                bin_name_norm,
                bin.full_path,
                bin.package_id,
                bin.app_id,
                i64::from(bin.is_primary),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn insert_permission(
        &mut self,
        app_id: i64,
        package_id: Option<i64>,
        perm: &PermissionEntry,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO app_permissions (
                app_id, package_id, perm_category, perm_target, access_mode,
                risk_tier, is_overridden, source
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(package_id, perm_category, perm_target, source) DO UPDATE SET
                access_mode = excluded.access_mode,
                risk_tier = excluded.risk_tier,
                is_overridden = excluded.is_overridden",
            params![
                app_id,
                package_id,
                perm.perm_category,
                perm.perm_target,
                perm.access_mode,
                perm.risk_tier,
                i64::from(perm.is_overridden),
                perm.source,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn insert_anti_feature(
        &mut self,
        app_id: i64,
        package_id: Option<i64>,
        af: &AntiFeature,
        detected_at: i64,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO app_anti_features (
                app_id, package_id, code, severity, evidence_url, detail, detected_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                app_id,
                package_id,
                af.code,
                af.severity,
                af.evidence_url,
                af.detail,
                detected_at,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn insert_advisory(&mut self, adv: &AdvisoryRecord) -> Result<(), DbError> {
        let cve_json = serde_json::to_string(&adv.cve_ids)?;
        let bz_json = serde_json::to_string(&adv.bz_ids)?;
        self.conn.execute(
            "INSERT INTO advisories (
                advisory_id, advisory_type, severity, title, description,
                issued_at, cve_ids_json, bz_ids_json, bodhi_url
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(advisory_id) DO UPDATE SET
                advisory_type = excluded.advisory_type,
                severity = excluded.severity,
                title = excluded.title,
                description = excluded.description,
                issued_at = excluded.issued_at,
                cve_ids_json = excluded.cve_ids_json,
                bz_ids_json = excluded.bz_ids_json,
                bodhi_url = excluded.bodhi_url",
            params![
                adv.advisory_id,
                adv.advisory_type,
                adv.severity,
                adv.title,
                adv.description,
                adv.issued_at,
                cve_json,
                bz_json,
                adv.bodhi_url,
            ],
        )?;

        for pkg in &adv.packages {
            self.conn.execute(
                "INSERT INTO advisory_packages (
                    advisory_id, pkg_name, arch, fixed_evr, affects_installed
                 ) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(advisory_id, pkg_name, arch) DO UPDATE SET
                    fixed_evr = excluded.fixed_evr,
                    affects_installed = excluded.affects_installed",
                params![
                    adv.advisory_id,
                    pkg.pkg_name,
                    pkg.arch,
                    pkg.fixed_evr,
                    i64::from(pkg.affects_installed),
                ],
            )?;
        }
        Ok(())
    }

    pub fn insert_sync_state(&mut self, st: &SyncStateRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO sync_state (
                source_id, source_kind, path_or_uri, mtime_ns, file_size, blake3_hex,
                etag, locale_tag, item_count, last_synced_at, status, error_msg
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(source_id) DO UPDATE SET
                source_kind = excluded.source_kind,
                path_or_uri = excluded.path_or_uri,
                mtime_ns = excluded.mtime_ns,
                file_size = excluded.file_size,
                blake3_hex = excluded.blake3_hex,
                etag = excluded.etag,
                locale_tag = excluded.locale_tag,
                item_count = excluded.item_count,
                last_synced_at = excluded.last_synced_at,
                status = excluded.status,
                error_msg = excluded.error_msg",
            params![
                st.source_id,
                st.source_kind,
                st.path_or_uri,
                st.mtime_ns,
                st.file_size,
                st.blake3_hex,
                st.etag,
                st.locale_tag,
                st.item_count,
                st.last_synced_at,
                st.status,
                st.error_msg,
            ],
        )?;
        Ok(())
    }

    pub fn insert_home_card(
        &mut self,
        section_key: &str,
        locale_tag: &str,
        rank_order: i64,
        card: &HomeCardDto,
        generated_at: i64,
    ) -> Result<(), DbError> {
        let payload_json = serde_json::to_string(card)?;
        self.conn.execute(
            "INSERT INTO home_cache (section_key, locale_tag, rank_order, app_id, payload_json, generated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(section_key, locale_tag, rank_order) DO UPDATE SET
                app_id = excluded.app_id,
                payload_json = excluded.payload_json,
                generated_at = excluded.generated_at",
            params![
                section_key,
                locale_tag,
                rank_order,
                if card.app_id > 0 { Some(card.app_id) } else { None },
                payload_json,
                generated_at,
            ],
        )?;
        Ok(())
    }

    pub fn insert_search_doc(&mut self, doc: &SearchDocInput<'_>) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO search_docs (
                app_id, name_text, bin_text, pkg_text, summary_text,
                keywords_text, categories_text, desc_text
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(app_id) DO UPDATE SET
                name_text = excluded.name_text,
                bin_text = excluded.bin_text,
                pkg_text = excluded.pkg_text,
                summary_text = excluded.summary_text,
                keywords_text = excluded.keywords_text,
                categories_text = excluded.categories_text,
                desc_text = excluded.desc_text",
            params![
                doc.app_id,
                doc.name_text,
                doc.bin_text,
                doc.pkg_text,
                doc.summary_text,
                doc.keywords_text,
                doc.categories_text,
                doc.desc_text,
            ],
        )?;
        Ok(())
    }

    pub fn insert_search_short_doc(
        &mut self,
        app_id: i64,
        ident_text: &str,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO search_short_docs (app_id, ident_text) VALUES (?1, ?2)
             ON CONFLICT(app_id) DO UPDATE SET ident_text = excluded.ident_text",
            params![app_id, ident_text],
        )?;
        Ok(())
    }

    /// Borrow the underlying write connection for custom bulk transactions.
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Refresh `search_docs` (`bin_text`/`pkg_text`) and `search_short_docs` (`ident_text`)
    /// from the inserted `apps`, `packages`, and `binaries` tables.
    fn sync_search_documents(&mut self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "INSERT OR IGNORE INTO search_docs (
                app_id, name_text, bin_text, pkg_text, summary_text,
                keywords_text, categories_text, desc_text
             )
             SELECT app_id,
                    display_name || CASE WHEN name_en != display_name THEN ' ' || name_en ELSE '' END,
                    '',
                    '',
                    summary || CASE WHEN summary_en != summary THEN ' ' || summary_en ELSE '' END,
                    '',
                    REPLACE(categories_pipe, '|', ' '),
                    SUBSTR(COALESCE(description_md, ''), 1, 600)
             FROM apps;

             UPDATE search_docs
             SET bin_text = COALESCE((
                     SELECT GROUP_CONCAT(bin_name, ' ')
                     FROM (SELECT DISTINCT bin_name FROM binaries WHERE binaries.app_id = search_docs.app_id)
                 ), '')
             WHERE bin_text = '';

             UPDATE search_docs
             SET pkg_text = COALESCE((
                     SELECT GROUP_CONCAT(pkg_name, ' ')
                     FROM (SELECT DISTINCT pkg_name FROM packages WHERE packages.app_id = search_docs.app_id)
                 ), '')
             WHERE pkg_text = '';

             INSERT OR IGNORE INTO search_short_docs (app_id, ident_text)
             SELECT a.app_id,
                    TRIM(
                        a.display_name
                        || CASE WHEN a.name_en != a.display_name THEN ' ' || a.name_en ELSE '' END
                        || ' ' || a.canonical_id
                        || CASE WHEN sd.bin_text != '' THEN ' ' || sd.bin_text ELSE '' END
                        || CASE WHEN sd.pkg_text != '' THEN ' ' || sd.pkg_text ELSE '' END
                        || CASE WHEN a.aliases_pipe != '' THEN ' ' || REPLACE(a.aliases_pipe, '|', ' ') ELSE '' END
                    )
             FROM apps a
             LEFT JOIN search_docs sd ON sd.app_id = a.app_id;",
        )?;
        Ok(())
    }

    /// Finalize indexes, verify foreign keys, switch to WAL, atomically swap `catalog.current`,
    /// and safely garbage-collect unreferenced older generations.
    pub fn finish(mut self) -> Result<CatalogSwapReport, DbError> {
        self.sync_search_documents()?;

        // Rebuild and optimize both external-content FTS5 tables.
        self.conn.execute_batch(
            "INSERT INTO fts_main(fts_main) VALUES('rebuild');
             INSERT INTO fts_main(fts_main) VALUES('optimize');
             INSERT INTO fts_short_tri(fts_short_tri) VALUES('rebuild');
             INSERT INTO fts_short_tri(fts_short_tri) VALUES('optimize');",
        )?;

        // Verify foreign key integrity before publishing generation.
        {
            let mut fk_stmt = self.conn.prepare("PRAGMA foreign_key_check")?;
            let mut rows = fk_stmt.query([])?;
            if let Some(row) = rows.next()? {
                let table: String = row.get(0)?;
                let rowid: i64 = row.get(1)?;
                let parent: String = row.get(2)?;
                return Err(DbError::ForeignKeyViolation(format!(
                    "table={table} rowid={rowid} parent={parent}"
                )));
            }
        }

        // Gather statistics & transition from bulk build pragmas to reader-safe WAL mode.
        self.conn.execute_batch(
            "ANALYZE;
             PRAGMA optimize;
             PRAGMA locking_mode = NORMAL;
             PRAGMA journal_mode = WAL;
             PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA synchronous = NORMAL;",
        )?;

        let db_path = self.db_path.clone();
        let generation = self.generation;
        let paths = self.paths.clone();

        // Close SQLite connection cleanly before fsync & atomic symlink swap.
        let conn = self
            .conn
            .0
            .take()
            .expect("staged catalog connection active");
        conn.close().map_err(|(_, e)| DbError::Sqlite(e))?;

        // Fsync database file.
        if let Ok(f) = File::open(&db_path) {
            let _ = f.sync_all();
        }

        // Atomic symlink swap: catalog.current.tmp -> catalog.current
        let rel_target = format!("catalog.g{generation}.db");
        let tmp_link = paths
            .cache_dir
            .join(format!("catalog.current.tmp.{}", std::process::id()));
        let current_link = paths.catalog_current();
        let _ = std::fs::remove_file(&tmp_link);
        std::os::unix::fs::symlink(&rel_target, &tmp_link)?;
        std::fs::rename(&tmp_link, &current_link)?;

        if let Ok(dir) = File::open(&paths.cache_dir) {
            let _ = dir.sync_all();
        }

        self.finished = true;

        // Safe old-generation GC: unlink only generations where non-blocking LOCK_EX succeeds.
        let gc_removed_generations = gc_old_generations(&paths, generation)?;
        debug!(
            generation,
            removed = ?gc_removed_generations,
            "swapped catalog generation"
        );

        Ok(CatalogSwapReport {
            generation,
            db_path,
            current_symlink: current_link,
            gc_removed_generations,
        })
    }
}

/// Durable `$XDG_STATE_HOME/boreal/state.db` connection (`synchronous=FULL`, `journal_mode=WAL`).
pub struct StateDb {
    conn: Connection,
    db_path: PathBuf,
}

impl StateDb {
    /// Open or initialize `paths.state_db()`.
    pub fn open(paths: &BorealPaths) -> Result<Self, DbError> {
        paths.ensure_dirs()?;
        Self::open_path(paths.state_db())
    }

    /// Open or initialize a durable state database at an explicit path.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let db_path = path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA trusted_schema = OFF;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;
             PRAGMA mmap_size = 8388608;
             PRAGMA cache_size = -2000;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(STATE_SCHEMA_SQL)?;
        conn.execute(
            "INSERT INTO state_meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO NOTHING",
            params![STATE_SCHEMA_VERSION],
        )?;

        Ok(Self { conn, db_path })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    // ==================== Transaction Journal (`tx_journal` & `tx_steps`) ====================

    pub fn enqueue_tx(&self, tx: &TxRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO tx_journal (
                tx_id, created_at, updated_at, priority, state, phase_cancellable,
                backend, operation, scope, lane, targets_json, resolved_plan_json,
                pre_snapshot_ref, progress_pct, bytes_done, bytes_total, retry_count,
                error_code, error_detail, boot_id
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20
             )",
            params![
                tx.tx_id,
                tx.created_at,
                tx.updated_at,
                tx.priority,
                tx.state.as_str(),
                i64::from(tx.phase_cancellable),
                tx.backend,
                tx.operation,
                tx.scope.as_str(),
                lane_to_str(tx.lane),
                tx.targets_json,
                tx.resolved_plan_json,
                tx.pre_snapshot_ref,
                tx.progress_pct,
                tx.bytes_done,
                tx.bytes_total,
                tx.retry_count,
                tx.error_code,
                tx.error_detail,
                tx.boot_id,
            ],
        )?;
        Ok(())
    }

    pub fn get_tx(&self, tx_id: &str) -> Result<Option<TxRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT tx_id, created_at, updated_at, priority, state, phase_cancellable,
                        backend, operation, scope, lane, targets_json, resolved_plan_json,
                        pre_snapshot_ref, progress_pct, bytes_done, bytes_total, retry_count,
                        error_code, error_detail, boot_id
                 FROM tx_journal WHERE tx_id = ?1",
                params![tx_id],
                row_to_tx_record,
            )
            .optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_tx_state(
        &self,
        tx_id: &str,
        state: TxState,
        phase_cancellable: bool,
        progress_pct: f64,
        bytes_done: i64,
        bytes_total: i64,
        error_code: Option<&str>,
        error_detail: Option<&str>,
        updated_at: i64,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE tx_journal
             SET state = ?2,
                 phase_cancellable = ?3,
                 progress_pct = ?4,
                 bytes_done = ?5,
                 bytes_total = ?6,
                 error_code = ?7,
                 error_detail = ?8,
                 updated_at = ?9
             WHERE tx_id = ?1",
            params![
                tx_id,
                state.as_str(),
                i64::from(phase_cancellable),
                progress_pct,
                bytes_done,
                bytes_total,
                error_code,
                error_detail,
                updated_at,
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn update_tx_plan(
        &self,
        tx_id: &str,
        resolved_plan_json: Option<&str>,
        pre_snapshot_ref: Option<&str>,
        updated_at: i64,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE tx_journal
             SET resolved_plan_json = COALESCE(?2, resolved_plan_json),
                 pre_snapshot_ref = COALESCE(?3, pre_snapshot_ref),
                 updated_at = ?4
             WHERE tx_id = ?1",
            params![tx_id, resolved_plan_json, pre_snapshot_ref, updated_at],
        )?;
        Ok(changed > 0)
    }

    pub fn increment_tx_retry(&self, tx_id: &str, updated_at: i64) -> Result<i32, DbError> {
        self.conn.execute(
            "UPDATE tx_journal
             SET retry_count = retry_count + 1, updated_at = ?2
             WHERE tx_id = ?1",
            params![tx_id, updated_at],
        )?;
        let count: i32 = self.conn.query_row(
            "SELECT retry_count FROM tx_journal WHERE tx_id = ?1",
            params![tx_id],
            |r| r.get(0),
        )?;
        Ok(count)
    }

    pub fn list_transactions(&self, limit: usize) -> Result<Vec<TxRecord>, DbError> {
        let limit = if limit == 0 { 100 } else { limit } as i64;
        let mut stmt = self.conn.prepare(
            "SELECT tx_id, created_at, updated_at, priority, state, phase_cancellable,
                    backend, operation, scope, lane, targets_json, resolved_plan_json,
                    pre_snapshot_ref, progress_pct, bytes_done, bytes_total, retry_count,
                    error_code, error_detail, boot_id
             FROM tx_journal
             ORDER BY created_at DESC, tx_id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], row_to_tx_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Delete finished (committed/cancelled/failed) Boreal journal entries, preserving active,
    /// staged-reboot and interrupted-recoverable transactions and their recovery data.
    pub fn purge_terminal_transactions(&self) -> Result<usize, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT tx_id FROM tx_journal WHERE state IN ('committed','canceled','failed')",
        )?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut removed = 0usize;
        for tx_id in ids {
            self.conn
                .execute("DELETE FROM tx_steps WHERE tx_id = ?1", params![tx_id])?;
            removed += self
                .conn
                .execute("DELETE FROM tx_journal WHERE tx_id = ?1", params![tx_id])?;
        }
        Ok(removed)
    }

    pub fn list_active_transactions(&self) -> Result<Vec<TxRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT tx_id, created_at, updated_at, priority, state, phase_cancellable,
                    backend, operation, scope, lane, targets_json, resolved_plan_json,
                    pre_snapshot_ref, progress_pct, bytes_done, bytes_total, retry_count,
                    error_code, error_detail, boot_id
             FROM tx_journal
             WHERE state NOT IN ('committed','canceled','failed')
             ORDER BY priority ASC, created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_tx_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_staged_reboot_transactions(&self) -> Result<Vec<TxRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT tx_id, created_at, updated_at, priority, state, phase_cancellable,
                    backend, operation, scope, lane, targets_json, resolved_plan_json,
                    pre_snapshot_ref, progress_pct, bytes_done, bytes_total, retry_count,
                    error_code, error_detail, boot_id
             FROM tx_journal
             WHERE state = 'staged_reboot'
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_tx_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Crash-recovery reconcile on daemon startup: marks any mid-execution transactions
    /// (`preflight`..`post_verify`) as `InterruptedRecoverable` so the daemon can cleanly
    /// verify, resume, or roll back without leaving stuck queue entries.
    pub fn recover_interrupted_transactions(
        &self,
        current_boot_id: &str,
        now: i64,
    ) -> Result<Vec<TxRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT tx_id, boot_id FROM tx_journal
             WHERE state IN ('preflight','resolving','awaiting_auth','downloading','staging','committing','post_verify')",
        )?;
        let interrupted: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        let mut recovered = Vec::new();
        for (tx_id, prev_boot) in interrupted {
            let reason = if prev_boot != current_boot_id {
                format!("interrupted across reboot (previous boot {prev_boot})")
            } else {
                "interrupted by daemon restart before completion".to_string()
            };
            self.conn.execute(
                "UPDATE tx_journal
                 SET state = 'interrupted_recoverable',
                     phase_cancellable = 1,
                     error_code = 'INTERRUPTED',
                     error_detail = ?2,
                     updated_at = ?3
                 WHERE tx_id = ?1",
                params![&tx_id, &reason, now],
            )?;
            if let Some(rec) = self.get_tx(&tx_id)? {
                recovered.push(rec);
            }
        }
        Ok(recovered)
    }

    pub fn record_tx_step(&self, step: &TxStepRecord) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO tx_steps (tx_id, seq, step_kind, state, checkpoint_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                step.tx_id,
                step.seq,
                step.step_kind,
                step.state,
                step.checkpoint_json,
                step.updated_at,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_tx_steps(&self, tx_id: &str) -> Result<Vec<TxStepRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT step_id, tx_id, seq, step_kind, state, checkpoint_json, updated_at
             FROM tx_steps
             WHERE tx_id = ?1
             ORDER BY seq ASC, step_id ASC",
        )?;
        let rows = stmt.query_map(params![tx_id], |r| {
            Ok(TxStepRecord {
                step_id: r.get(0)?,
                tx_id: r.get(1)?,
                seq: r.get(2)?,
                step_kind: r.get(3)?,
                state: r.get(4)?,
                checkpoint_json: r.get(5)?,
                updated_at: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ==================== Boot Coordination (`boot_coordination`) ====================

    pub fn upsert_boot_coordination(&self, rec: &BootCoordinationRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO boot_coordination (
                coord_id, step_order, backend_id, expected_state, boot_id, status, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(coord_id) DO UPDATE SET
                step_order = excluded.step_order,
                backend_id = excluded.backend_id,
                expected_state = excluded.expected_state,
                boot_id = excluded.boot_id,
                status = excluded.status",
            params![
                rec.coord_id,
                rec.step_order,
                rec.backend_id,
                rec.expected_state,
                rec.boot_id,
                rec.status,
                rec.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_boot_coordination(&self) -> Result<Vec<BootCoordinationRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT coord_id, step_order, backend_id, expected_state, boot_id, status, created_at
             FROM boot_coordination
             ORDER BY step_order ASC, created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BootCoordinationRecord {
                coord_id: r.get(0)?,
                step_order: r.get(1)?,
                backend_id: r.get(2)?,
                expected_state: r.get(3)?,
                boot_id: r.get(4)?,
                status: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_boot_coordination_status(
        &self,
        coord_id: &str,
        status: &str,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE boot_coordination SET status = ?2 WHERE coord_id = ?1",
            params![coord_id, status],
        )?;
        Ok(changed > 0)
    }

    pub fn clear_boot_coordination(&self, coord_id: &str) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "DELETE FROM boot_coordination WHERE coord_id = ?1",
            params![coord_id],
        )?;
        Ok(changed > 0)
    }

    // ==================== Auto-Masks (`auto_masks`) ====================

    pub fn upsert_auto_mask(&self, mask: &AutoMaskRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO auto_masks (backend_id, app_id, pinned_commit, blocked_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(backend_id, app_id) DO UPDATE SET
                pinned_commit = excluded.pinned_commit,
                blocked_version = excluded.blocked_version,
                created_at = excluded.created_at",
            params![
                mask.backend_id,
                mask.app_id,
                mask.pinned_commit,
                mask.blocked_version,
                mask.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_auto_mask(
        &self,
        backend_id: &str,
        app_id: &str,
    ) -> Result<Option<AutoMaskRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, backend_id, app_id, pinned_commit, blocked_version, created_at
                 FROM auto_masks WHERE backend_id = ?1 AND app_id = ?2",
                params![backend_id, app_id],
                |r| {
                    Ok(AutoMaskRecord {
                        id: r.get(0)?,
                        backend_id: r.get(1)?,
                        app_id: r.get(2)?,
                        pinned_commit: r.get(3)?,
                        blocked_version: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn list_auto_masks(&self) -> Result<Vec<AutoMaskRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, backend_id, app_id, pinned_commit, blocked_version, created_at
             FROM auto_masks ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AutoMaskRecord {
                id: r.get(0)?,
                backend_id: r.get(1)?,
                app_id: r.get(2)?,
                pinned_commit: r.get(3)?,
                blocked_version: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn remove_auto_mask(&self, backend_id: &str, app_id: &str) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "DELETE FROM auto_masks WHERE backend_id = ?1 AND app_id = ?2",
            params![backend_id, app_id],
        )?;
        Ok(changed > 0)
    }

    /// Returns the matching [`AutoMaskRecord`] if `available_version` is strictly newer than
    /// `blocked_version` via `as_vercmp` / `rpmvercmp` (eligible for unmask prompt).
    pub fn check_unmask_eligible(
        &self,
        backend_id: &str,
        app_id: &str,
        available_version: &str,
    ) -> Result<Option<AutoMaskRecord>, DbError> {
        let Some(mask) = self.get_auto_mask(backend_id, app_id)? else {
            return Ok(None);
        };
        if vercmp(available_version, &mask.blocked_version) == Ordering::Greater {
            Ok(Some(mask))
        } else {
            Ok(None)
        }
    }

    // ==================== User Pins / Skips / Soaks (`user_pins`) ====================

    pub fn upsert_user_pin(&self, pin: &UserPinRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO user_pins (
                target_kind, target_key, pref_kind, pref_value, reason, created_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(target_kind, target_key, pref_kind) DO UPDATE SET
                pref_value = excluded.pref_value,
                reason = excluded.reason,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at",
            params![
                pin.target_kind,
                pin.target_key,
                pin.pref_kind,
                pin.pref_value,
                pin.reason,
                pin.created_at,
                pin.expires_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_user_pin(
        &self,
        target_kind: &str,
        target_key: &str,
        pref_kind: &str,
    ) -> Result<Option<UserPinRecord>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT pin_id, target_kind, target_key, pref_kind, pref_value, reason, created_at, expires_at
                 FROM user_pins
                 WHERE target_kind = ?1 AND target_key = ?2 AND pref_kind = ?3",
                params![target_kind, target_key, pref_kind],
                row_to_user_pin,
            )
            .optional()?)
    }

    pub fn list_user_pins(&self, pref_kind: Option<&str>) -> Result<Vec<UserPinRecord>, DbError> {
        let mut out = Vec::new();
        if let Some(kind) = pref_kind {
            let mut stmt = self.conn.prepare(
                "SELECT pin_id, target_kind, target_key, pref_kind, pref_value, reason, created_at, expires_at
                 FROM user_pins WHERE pref_kind = ?1 ORDER BY created_at DESC",
            )?;
            for r in stmt.query_map(params![kind], row_to_user_pin)? {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT pin_id, target_kind, target_key, pref_kind, pref_value, reason, created_at, expires_at
                 FROM user_pins ORDER BY created_at DESC",
            )?;
            for r in stmt.query_map([], row_to_user_pin)? {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn remove_user_pin(
        &self,
        target_kind: &str,
        target_key: &str,
        pref_kind: &str,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "DELETE FROM user_pins WHERE target_kind = ?1 AND target_key = ?2 AND pref_kind = ?3",
            params![target_kind, target_key, pref_kind],
        )?;
        Ok(changed > 0)
    }

    pub fn prune_expired_pins(&self, now: i64) -> Result<usize, DbError> {
        Ok(self.conn.execute(
            "DELETE FROM user_pins WHERE expires_at IS NOT NULL AND expires_at <= ?1",
            params![now],
        )?)
    }

    // ==================== Media Cache LRU (`media_cache`) ====================

    pub fn upsert_media_entry(&self, entry: &MediaCacheEntry) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO media_cache (
                cache_key, url, app_id_hint, media_kind, rel_path, mime_type,
                width, height, scale_factor, bytes_on_disk, etag,
                last_accessed_at, created_at, pin_count, http_status, negative_expires_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16
             )
             ON CONFLICT(cache_key) DO UPDATE SET
                url = excluded.url,
                app_id_hint = excluded.app_id_hint,
                media_kind = excluded.media_kind,
                rel_path = excluded.rel_path,
                mime_type = excluded.mime_type,
                width = excluded.width,
                height = excluded.height,
                scale_factor = excluded.scale_factor,
                bytes_on_disk = excluded.bytes_on_disk,
                etag = excluded.etag,
                last_accessed_at = excluded.last_accessed_at,
                pin_count = excluded.pin_count,
                http_status = excluded.http_status,
                negative_expires_at = excluded.negative_expires_at",
            params![
                entry.cache_key,
                entry.url,
                entry.app_id_hint,
                entry.media_kind,
                entry.rel_path,
                entry.mime_type,
                entry.width,
                entry.height,
                entry.scale_factor,
                entry.bytes_on_disk,
                entry.etag,
                entry.last_accessed_at,
                entry.created_at,
                entry.pin_count,
                entry.http_status,
                entry.negative_expires_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_media_entry(&self, cache_key: &str) -> Result<Option<MediaCacheEntry>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT cache_key, url, app_id_hint, media_kind, rel_path, mime_type,
                        width, height, scale_factor, bytes_on_disk, etag,
                        last_accessed_at, created_at, pin_count, http_status, negative_expires_at
                 FROM media_cache WHERE cache_key = ?1",
                params![cache_key],
                row_to_media_entry,
            )
            .optional()?)
    }

    pub fn touch_media_entry(&self, cache_key: &str, accessed_at: i64) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE media_cache SET last_accessed_at = ?2 WHERE cache_key = ?1",
            params![cache_key, accessed_at],
        )?;
        Ok(changed > 0)
    }

    pub fn media_total_bytes(&self) -> Result<i64, DbError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(bytes_on_disk), 0) FROM media_cache",
            [],
            |r| r.get(0),
        )?)
    }

    /// Evict oldest unpinned (`pin_count == 0`) media entries until total disk bytes <= `target_bytes`.
    /// Returns the evicted rows so the caller can unlink their files from disk.
    pub fn evict_media_lru(&self, target_bytes: i64) -> Result<Vec<MediaCacheEntry>, DbError> {
        let mut total = self.media_total_bytes()?;
        if total <= target_bytes {
            return Ok(Vec::new());
        }

        let mut stmt = self.conn.prepare(
            "SELECT cache_key, url, app_id_hint, media_kind, rel_path, mime_type,
                    width, height, scale_factor, bytes_on_disk, etag,
                    last_accessed_at, created_at, pin_count, http_status, negative_expires_at
             FROM media_cache
             WHERE pin_count = 0
             ORDER BY last_accessed_at ASC, cache_key ASC",
        )?;
        let candidates: Vec<MediaCacheEntry> = stmt
            .query_map([], row_to_media_entry)?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        let mut evicted = Vec::new();
        for entry in candidates {
            if total <= target_bytes {
                break;
            }
            self.conn.execute(
                "DELETE FROM media_cache WHERE cache_key = ?1",
                params![&entry.cache_key],
            )?;
            total = (total - entry.bytes_on_disk).max(0);
            evicted.push(entry);
        }
        Ok(evicted)
    }

    pub fn remove_media_entry(&self, cache_key: &str) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "DELETE FROM media_cache WHERE cache_key = ?1",
            params![cache_key],
        )?;
        Ok(changed > 0)
    }

    /// Remove all media cache index rows after the cache directory has been cleared.
    pub fn clear_media_cache_index(&self) -> Result<usize, DbError> {
        Ok(self.conn.execute("DELETE FROM media_cache", [])?)
    }

    /// Sum indexed media bytes grouped by `media_kind` (`icon`, `screenshot`, `banner`).
    pub fn media_bytes_by_kind(&self) -> Result<std::collections::BTreeMap<String, u64>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT media_kind, COALESCE(SUM(bytes_on_disk), 0) FROM media_cache GROUP BY media_kind",
        )?;
        let rows = stmt.query_map([], |r| {
            let kind: String = r.get(0)?;
            let bytes: i64 = r.get(1)?;
            Ok((kind, bytes.max(0) as u64))
        })?;
        let mut out = std::collections::BTreeMap::new();
        for row in rows {
            let (kind, bytes) = row?;
            out.insert(kind, bytes);
        }
        Ok(out)
    }

    // ==================== Coexistence Backup (`coexistence_backup`) ====================

    /// Save the pre-Boreal original setting for reversible coexistence handoff.
    /// Uses `INSERT OR IGNORE` so repeated handoffs never overwrite the original backup value.
    pub fn save_coexistence_backup(
        &self,
        key: &str,
        orig_value: &str,
        saved_at: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO coexistence_backup (key, orig_value, saved_at)
             VALUES (?1, ?2, ?3)",
            params![key, orig_value, saved_at],
        )?;
        Ok(())
    }

    pub fn get_coexistence_backup(&self, key: &str) -> Result<Option<CoexistenceBackup>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT key, orig_value, saved_at FROM coexistence_backup WHERE key = ?1",
                params![key],
                |r| {
                    Ok(CoexistenceBackup {
                        key: r.get(0)?,
                        orig_value: r.get(1)?,
                        saved_at: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn list_coexistence_backups(&self) -> Result<Vec<CoexistenceBackup>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, orig_value, saved_at FROM coexistence_backup ORDER BY key ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok(CoexistenceBackup {
                key: r.get(0)?,
                orig_value: r.get(1)?,
                saved_at: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn remove_coexistence_backup(&self, key: &str) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "DELETE FROM coexistence_backup WHERE key = ?1",
            params![key],
        )?;
        Ok(changed > 0)
    }
}

// ==================== Internal Helpers ====================

const SELECT_APP_SQL: &str = "
SELECT a.app_id, a.canonical_id, a.app_kind, a.display_name, a.name_norm, a.name_en,
       a.summary, a.summary_en, a.description_md, a.developer_name, a.homepage_url,
       a.vcs_url, a.bugtracker_url, a.license_spdx, a.is_foss, a.trust_tier, a.is_verified,
       a.verify_method, a.verify_detail, a.source_mask, a.installed_mask, a.has_update,
       a.has_security_update, a.icon_local_path, a.icon_remote_url, a.accent_color_hex,
       a.screenshots_json, a.categories_pipe, a.oars_rating_json, a.popularity_score,
       a.desktop_id, a.aliases_pipe, a.updated_at, COALESCE(sd.keywords_text, '')
FROM apps a
LEFT JOIN search_docs sd ON sd.app_id = a.app_id";

fn row_to_app_record(r: &Row<'_>) -> rusqlite::Result<AppRecord> {
    let app_kind_s: String = r.get(2)?;
    let screenshots_json: Option<String> = r.get(26)?;
    let screenshots: Vec<ScreenshotAsset> = screenshots_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let categories_pipe: String = r.get(27)?;
    let aliases_pipe: String = r.get(31)?;
    let keywords_text: String = r.get(33)?;

    Ok(AppRecord {
        app_id: r.get(0)?,
        canonical_id: r.get(1)?,
        app_kind: AppKind::parse_str(&app_kind_s),
        display_name: r.get(3)?,
        name_norm: r.get(4)?,
        name_en: r.get(5)?,
        summary: r.get(6)?,
        summary_en: r.get(7)?,
        description_md: r.get(8)?,
        developer_name: r.get(9)?,
        homepage_url: r.get(10)?,
        vcs_url: r.get(11)?,
        bugtracker_url: r.get(12)?,
        license_spdx: r.get(13)?,
        is_foss: r.get::<_, i64>(14)? != 0,
        trust_tier: TrustTier::from_i64(r.get(15)?),
        is_verified: r.get::<_, i64>(16)? != 0,
        verify_method: r.get(17)?,
        verify_detail: r.get(18)?,
        source_mask: r.get(19)?,
        installed_mask: r.get(20)?,
        has_update: r.get::<_, i64>(21)? != 0,
        has_security_update: r.get::<_, i64>(22)? != 0,
        icon_local_path: r.get(23)?,
        icon_remote_url: r.get(24)?,
        accent_color_hex: r.get(25)?,
        screenshots,
        categories: decode_pipe_list(&categories_pipe),
        keywords: decode_pipe_list(&keywords_text),
        oars_rating_json: r.get(28)?,
        popularity_score: r.get(29)?,
        desktop_id: r.get(30)?,
        aliases: decode_pipe_list(&aliases_pipe),
        updated_at: r.get(32)?,
    })
}

fn row_to_package_record(r: &Row<'_>) -> rusqlite::Result<PackageRecord> {
    let source_kind_s: String = r.get(2)?;
    let scope_s: String = r.get(7)?;
    Ok(PackageRecord {
        package_id: r.get(0)?,
        app_id: r.get(1)?,
        source_kind: SourceKind::parse_str(&source_kind_s),
        origin: r.get(3)?,
        pkg_name: r.get(4)?,
        pkg_name_norm: r.get(5)?,
        arch: r.get(6)?,
        scope: InstallScope::parse_str(&scope_s),
        branch: r.get(8)?,
        ref_string: r.get(9)?,
        is_installed: r.get::<_, i64>(10)? != 0,
        installed_evr: r.get(11)?,
        available_evr: r.get(12)?,
        has_update: r.get::<_, i64>(13)? != 0,
        install_reason: r.get(14)?,
        download_bytes: r.get(15)?,
        install_bytes: r.get(16)?,
        license_spdx: r.get(17)?,
        summary: r.get(18)?,
        homepage_url: r.get(19)?,
        source_rpm: r.get(20)?,
        comps_group: r.get(21)?,
        flatpak_runtime: r.get(22)?,
        flatpak_eol: r.get(23)?,
        build_time: r.get(24)?,
        install_time: r.get(25)?,
        provenance_json: r.get(26)?,
    })
}

fn row_to_sync_state(r: &Row<'_>) -> rusqlite::Result<SyncStateRecord> {
    Ok(SyncStateRecord {
        source_id: r.get(0)?,
        source_kind: r.get(1)?,
        path_or_uri: r.get(2)?,
        mtime_ns: r.get(3)?,
        file_size: r.get(4)?,
        blake3_hex: r.get(5)?,
        etag: r.get(6)?,
        locale_tag: r.get(7)?,
        item_count: r.get(8)?,
        last_synced_at: r.get(9)?,
        status: r.get(10)?,
        error_msg: r.get(11)?,
    })
}

fn row_to_tx_record(r: &Row<'_>) -> rusqlite::Result<TxRecord> {
    let state_s: String = r.get(4)?;
    let scope_s: String = r.get(8)?;
    let lane_s: String = r.get(9)?;
    Ok(TxRecord {
        tx_id: r.get(0)?,
        created_at: r.get(1)?,
        updated_at: r.get(2)?,
        priority: r.get(3)?,
        state: TxState::parse_str(&state_s),
        phase_cancellable: r.get::<_, i64>(5)? != 0,
        backend: r.get(6)?,
        operation: r.get(7)?,
        scope: InstallScope::parse_str(&scope_s),
        lane: str_to_lane(&lane_s),
        targets_json: r.get(10)?,
        resolved_plan_json: r.get(11)?,
        pre_snapshot_ref: r.get(12)?,
        progress_pct: r.get(13)?,
        bytes_done: r.get(14)?,
        bytes_total: r.get(15)?,
        retry_count: r.get(16)?,
        error_code: r.get(17)?,
        error_detail: r.get(18)?,
        boot_id: r.get(19)?,
    })
}

fn row_to_user_pin(r: &Row<'_>) -> rusqlite::Result<UserPinRecord> {
    Ok(UserPinRecord {
        pin_id: r.get(0)?,
        target_kind: r.get(1)?,
        target_key: r.get(2)?,
        pref_kind: r.get(3)?,
        pref_value: r.get(4)?,
        reason: r.get(5)?,
        created_at: r.get(6)?,
        expires_at: r.get(7)?,
    })
}

fn row_to_media_entry(r: &Row<'_>) -> rusqlite::Result<MediaCacheEntry> {
    Ok(MediaCacheEntry {
        cache_key: r.get(0)?,
        url: r.get(1)?,
        app_id_hint: r.get(2)?,
        media_kind: r.get(3)?,
        rel_path: r.get(4)?,
        mime_type: r.get(5)?,
        width: r.get(6)?,
        height: r.get(7)?,
        scale_factor: r.get(8)?,
        bytes_on_disk: r.get(9)?,
        etag: r.get(10)?,
        last_accessed_at: r.get(11)?,
        created_at: r.get(12)?,
        pin_count: r.get(13)?,
        http_status: r.get(14)?,
        negative_expires_at: r.get(15)?,
    })
}

fn lane_to_str(lane: UpdateLane) -> &'static str {
    match lane {
        UpdateLane::Lane1Live => "live",
        UpdateLane::Lane2OfflineReboot => "offline_reboot",
    }
}

fn str_to_lane(s: &str) -> UpdateLane {
    match s {
        "offline_reboot" | "lane2_offline_reboot" | "offline" => UpdateLane::Lane2OfflineReboot,
        _ => UpdateLane::Lane1Live,
    }
}

pub(crate) fn encode_pipe_list(items: &[String]) -> String {
    let cleaned: Vec<&str> = items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        String::new()
    } else {
        format!("|{}|", cleaned.join("|"))
    }
}

pub(crate) fn decode_pipe_list(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn parse_generation_from_path(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("catalog.g")?.strip_suffix(".db")?;
    rest.parse::<u64>().ok()
}

fn discover_max_generation(paths: &BorealPaths) -> Result<u64, DbError> {
    let mut max_gen = 0u64;
    if let Ok(target) = std::fs::read_link(paths.catalog_current())
        && let Some(g) = parse_generation_from_path(&target)
    {
        max_gen = max_gen.max(g);
    }
    if let Ok(entries) = std::fs::read_dir(&paths.cache_dir) {
        for entry in entries.flatten() {
            if let Some(g) = parse_generation_from_path(&entry.path()) {
                max_gen = max_gen.max(g);
            }
        }
    }
    Ok(max_gen)
}

fn remove_db_family(db_path: &Path) {
    let _ = std::fs::remove_file(db_path);
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = std::fs::remove_file(PathBuf::from(wal));
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = std::fs::remove_file(PathBuf::from(shm));
}

fn gc_old_generations(paths: &BorealPaths, active_gen: u64) -> Result<Vec<u64>, DbError> {
    let mut removed = Vec::new();
    let entries = std::fs::read_dir(&paths.cache_dir)?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(gen_num) = parse_generation_from_path(&path) else {
            continue;
        };
        if gen_num == active_gen {
            continue;
        }
        let lock_path = paths.catalog_use_lock(gen_num);
        let lock_file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(_) => continue,
        };

        // Non-blocking exclusive flock succeeds ONLY when zero readers hold LOCK_SH.
        if flock(&lock_file, FlockOperation::NonBlockingLockExclusive).is_ok() {
            remove_db_family(&path);
            drop(lock_file);
            let _ = std::fs::remove_file(&lock_path);
            removed.push(gen_num);
        }
    }
    removed.sort_unstable();
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::source_bits;
    use tempfile::TempDir;

    fn sample_app(canonical_id: &str, name: &str, installed: bool) -> AppRecord {
        AppRecord {
            app_id: 0,
            canonical_id: canonical_id.to_string(),
            app_kind: AppKind::Desktop,
            display_name: name.to_string(),
            name_norm: normalize_search_key(name),
            name_en: name.to_string(),
            summary: format!("{name} summary"),
            summary_en: format!("{name} summary"),
            description_md: Some(format!("Full description for {name}")),
            developer_name: Some("Upstream Team".to_string()),
            homepage_url: Some("https://example.org".to_string()),
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("MPL-2.0".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("website".to_string()),
            verify_detail: Some("example.org".to_string()),
            source_mask: source_bits::FLATPAK_FLATHUB | source_bits::RPM_FEDORA,
            installed_mask: if installed {
                source_bits::FLATPAK_FLATHUB
            } else {
                0
            },
            has_update: installed,
            has_security_update: installed,
            icon_local_path: None,
            icon_remote_url: Some("https://example.org/icon.png".to_string()),
            accent_color_hex: Some("#3584e4".to_string()),
            screenshots: vec![ScreenshotAsset {
                thumb_url: None,
                source_url: "https://example.org/shot.png".to_string(),
                width: Some(1280),
                height: Some(720),
                caption: Some("Main".to_string()),
            }],
            categories: vec!["Network".to_string(), "WebBrowser".to_string()],
            keywords: vec!["browser".to_string(), "web".to_string()],
            oars_rating_json: None,
            popularity_score: 95.0,
            desktop_id: Some(format!("{canonical_id}.desktop")),
            aliases: vec!["firefox".to_string()],
            updated_at: 1_760_000_000,
        }
    }

    #[test]
    fn catalog_generation_swap_reader_lock_gc_and_queries() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());

        // Build Generation 1
        let mut b1 = CatalogBuilder::begin(&paths).unwrap();
        let app_id = b1
            .insert_app(&sample_app("org.mozilla.firefox", "Firefox", true))
            .unwrap();
        let pkg_id = b1
            .insert_package(&PackageRecord {
                package_id: 0,
                app_id,
                source_kind: SourceKind::Flatpak,
                origin: "flathub".to_string(),
                pkg_name: "org.mozilla.firefox".to_string(),
                pkg_name_norm: "org.mozilla.firefox".to_string(),
                arch: "x86_64".to_string(),
                scope: InstallScope::System,
                branch: "stable".to_string(),
                ref_string: "app/org.mozilla.firefox/x86_64/stable".to_string(),
                is_installed: true,
                installed_evr: Some("137.0".to_string()),
                available_evr: Some("138.0".to_string()),
                has_update: true,
                install_reason: "user".to_string(),
                download_bytes: 95_000_000,
                install_bytes: 280_000_000,
                license_spdx: Some("MPL-2.0".to_string()),
                summary: "Web browser".to_string(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: Some("org.freedesktop.Platform/x86_64/26.08".to_string()),
                flatpak_eol: None,
                build_time: 1_760_000_000,
                install_time: 1_759_000_000,
                provenance_json: None,
            })
            .unwrap();
        b1.insert_binary(&BinaryRecord {
            bin_name: "firefox".to_string(),
            full_path: "/usr/bin/firefox".to_string(),
            package_id: pkg_id,
            app_id,
            is_primary: true,
        })
        .unwrap();
        b1.insert_permission(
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
        b1.insert_anti_feature(
            app_id,
            Some(pkg_id),
            &AntiFeature {
                code: "KNOWN_CVE".to_string(),
                severity: "high".to_string(),
                evidence_url: None,
                detail: "CVE-2026-0001".to_string(),
            },
            1_760_000_000,
        )
        .unwrap();
        b1.insert_advisory(&AdvisoryRecord {
            advisory_id: "FEDORA-2026-123456".to_string(),
            advisory_type: "security".to_string(),
            severity: "critical".to_string(),
            title: "Firefox security update".to_string(),
            description: "Fixes memory safety issue".to_string(),
            issued_at: 1_760_000_000,
            cve_ids: vec!["CVE-2026-0001".to_string()],
            bz_ids: vec!["2345678".to_string()],
            bodhi_url: Some(
                "https://bodhi.fedoraproject.org/updates/FEDORA-2026-123456".to_string(),
            ),
            packages: vec![AdvisoryPackage {
                pkg_name: "org.mozilla.firefox".to_string(),
                arch: "x86_64".to_string(),
                fixed_evr: "138.0".to_string(),
                affects_installed: true,
            }],
        })
        .unwrap();
        b1.insert_sync_state(&SyncStateRecord {
            source_id: "flathub".to_string(),
            source_kind: "flatpak".to_string(),
            path_or_uri: "/var/lib/flatpak/appstream/flathub/x86_64/active/appstream.xml.gz"
                .to_string(),
            mtime_ns: 12345,
            file_size: 4096,
            blake3_hex: "deadbeef".to_string(),
            etag: None,
            locale_tag: "en_US".to_string(),
            item_count: 1,
            last_synced_at: 1_760_000_000,
            status: "ok".to_string(),
            error_msg: None,
        })
        .unwrap();
        b1.insert_home_card(
            "featured",
            "C",
            0,
            &HomeCardDto {
                app_id,
                canonical_id: "org.mozilla.firefox".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Firefox".to_string(),
                summary: "Firefox summary".to_string(),
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: Some("#3584e4".to_string()),
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                is_foss: true,
                primary_source: "flathub".to_string(),
                source_count: 2,
                installed: true,
                categories: Vec::new(),
            },
            1_760_000_000,
        )
        .unwrap();

        let swap1 = b1.finish().unwrap();
        assert_eq!(swap1.generation, 1);

        // Open reader on Generation 1 (acquires LOCK_SH on catalog.g1.use).
        let reader1 = CatalogDb::open_current(&paths).unwrap();
        assert_eq!(reader1.generation(), Some(1));
        let _ih = reader1.interrupt_handle();

        // Verify query_only=ON rejects writes.
        assert!(
            reader1
                .connection()
                .execute("INSERT INTO meta (key, value) VALUES ('x','y')", [])
                .is_err()
        );

        let app = reader1
            .get_app_by_canonical_id("org.mozilla.firefox")
            .unwrap()
            .unwrap();
        assert_eq!(app.display_name, "Firefox");
        assert_eq!(app.keywords, vec!["browser", "web"]);
        assert_eq!(
            reader1
                .get_app_by_id(app.app_id)
                .unwrap()
                .unwrap()
                .canonical_id,
            "org.mozilla.firefox"
        );
        assert_eq!(reader1.get_packages_for_app(app.app_id).unwrap().len(), 1);
        assert_eq!(reader1.get_binaries_for_app(app.app_id).unwrap().len(), 1);
        assert_eq!(
            reader1.get_permissions_for_app(app.app_id).unwrap().len(),
            1
        );
        assert_eq!(
            reader1.get_anti_features_for_app(app.app_id).unwrap().len(),
            1
        );
        assert_eq!(reader1.list_installed_apps().unwrap().len(), 1);
        assert_eq!(reader1.list_updatable_apps().unwrap().len(), 1);
        assert_eq!(reader1.list_advisories(true).unwrap().len(), 1);
        assert_eq!(
            reader1.get_home_section("featured", "en_US").unwrap().len(),
            1
        );
        assert_eq!(
            reader1
                .get_sync_state("flathub")
                .unwrap()
                .unwrap()
                .blake3_hex,
            "deadbeef"
        );
        let stats = reader1.catalog_stats().unwrap();
        assert_eq!(stats.apps_count, 1);
        assert_eq!(stats.packages_count, 1);
        assert_eq!(stats.binaries_count, 1);
        assert_eq!(stats.installed_apps_count, 1);
        assert_eq!(stats.updatable_apps_count, 1);
        assert_eq!(stats.security_updates_count, 1);
        assert_eq!(stats.advisories_count, 1);

        // Build Generation 2 while reader1 STILL holds Gen 1 open!
        let mut b2 = CatalogBuilder::begin(&paths).unwrap();
        b2.insert_app(&sample_app("com.obsproject.Studio", "OBS Studio", false))
            .unwrap();
        let swap2 = b2.finish().unwrap();
        assert_eq!(swap2.generation, 2);
        // Gen 1 MUST NOT be GC'd while reader1 is open!
        assert!(swap2.gc_removed_generations.is_empty());
        assert!(paths.catalog_gen(1).exists());

        // Old reader still serves Gen 1 without error; new reader serves Gen 2.
        assert!(
            reader1
                .get_app_by_canonical_id("org.mozilla.firefox")
                .unwrap()
                .is_some()
        );
        let reader2 = CatalogDb::open_current(&paths).unwrap();
        assert_eq!(reader2.generation(), Some(2));
        assert!(
            reader2
                .get_app_by_canonical_id("com.obsproject.Studio")
                .unwrap()
                .is_some()
        );

        // Drop reader1 and build Generation 3 -> Gen 1 MUST now be safely GC'd while Gen 2 stays alive!
        drop(reader1);
        let mut b3 = CatalogBuilder::begin(&paths).unwrap();
        b3.insert_app(&sample_app("org.gimp.GIMP", "GIMP", false))
            .unwrap();
        let swap3 = b3.finish().unwrap();
        assert_eq!(swap3.generation, 3);
        assert_eq!(swap3.gc_removed_generations, vec![1]);
        assert!(!paths.catalog_gen(1).exists());
        assert!(paths.catalog_gen(2).exists());
        drop(reader2);

        // Simulate an aborted / crashed sync (drop builder without calling finish()) -> Gen 3 stays intact!
        {
            let mut aborted = CatalogBuilder::begin(&paths).unwrap();
            assert_eq!(aborted.generation(), 4);
            aborted
                .insert_app(&sample_app("org.broken.HalfWritten", "HalfWritten", false))
                .unwrap();
        }
        assert!(!paths.catalog_gen(4).exists());
        let reader3 = CatalogDb::open_current(&paths).unwrap();
        assert_eq!(reader3.generation(), Some(3));
        assert!(
            reader3
                .get_app_by_canonical_id("org.gimp.GIMP")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn state_db_tx_recovery_pins_masks_media_lru_and_coexistence() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let state = StateDb::open(&paths).unwrap();

        // 1. Enqueue & crash-recover an in-flight transaction
        let tx = TxRecord {
            tx_id: "01950000-0000-7000-8000-000000000001".to_string(),
            created_at: 1000,
            updated_at: 1000,
            priority: 0,
            state: TxState::Downloading,
            phase_cancellable: true,
            backend: "flatpak".to_string(),
            operation: "install".to_string(),
            scope: InstallScope::System,
            lane: UpdateLane::Lane1Live,
            targets_json: r#"["com.obsproject.Studio"]"#.to_string(),
            resolved_plan_json: None,
            pre_snapshot_ref: None,
            progress_pct: 42.5,
            bytes_done: 50_000,
            bytes_total: 120_000,
            retry_count: 0,
            error_code: None,
            error_detail: None,
            boot_id: "boot-old".to_string(),
        };
        state.enqueue_tx(&tx).unwrap();
        state
            .record_tx_step(&TxStepRecord {
                step_id: 0,
                tx_id: tx.tx_id.clone(),
                seq: 1,
                step_kind: "snapshot_data".to_string(),
                state: "done".to_string(),
                checkpoint_json: Some(r#"{"sha256":"abcd"}"#.to_string()),
                updated_at: 1001,
            })
            .unwrap();
        assert_eq!(state.list_tx_steps(&tx.tx_id).unwrap().len(), 1);

        let recovered = state
            .recover_interrupted_transactions("boot-new", 2000)
            .unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].state, TxState::InterruptedRecoverable);
        assert_eq!(recovered[0].error_code.as_deref(), Some("INTERRUPTED"));
        assert_eq!(state.increment_tx_retry(&tx.tx_id, 2005).unwrap(), 1);

        // 2. Boot coordination
        state
            .upsert_boot_coordination(&BootCoordinationRecord {
                coord_id: "fwupd-step-1".to_string(),
                step_order: 1,
                backend_id: "fwupd".to_string(),
                expected_state: "flashed".to_string(),
                boot_id: "boot-new".to_string(),
                status: "armed".to_string(),
                created_at: 2010,
            })
            .unwrap();
        assert!(
            state
                .update_boot_coordination_status("fwupd-step-1", "verified")
                .unwrap()
        );
        assert_eq!(
            state.list_boot_coordination().unwrap()[0].status,
            "verified"
        );

        // 3. Auto-mask + vercmp unmask check
        state
            .upsert_auto_mask(&AutoMaskRecord {
                id: 0,
                backend_id: "flatpak".to_string(),
                app_id: "com.obsproject.Studio".to_string(),
                pinned_commit: "abc123".to_string(),
                blocked_version: "31.0.2".to_string(),
                created_at: 2020,
            })
            .unwrap();
        assert!(
            state
                .check_unmask_eligible("flatpak", "com.obsproject.Studio", "31.0.2")
                .unwrap()
                .is_none()
        );
        assert!(
            state
                .check_unmask_eligible("flatpak", "com.obsproject.Studio", "31.0.3")
                .unwrap()
                .is_some()
        );

        // 4. User pins & expiry pruning
        state
            .upsert_user_pin(&UserPinRecord {
                pin_id: 0,
                target_kind: "app".to_string(),
                target_key: "org.mozilla.firefox".to_string(),
                pref_kind: "soak_days".to_string(),
                pref_value: "3".to_string(),
                reason: "wait for regressions".to_string(),
                created_at: 2000,
                expires_at: Some(2500),
            })
            .unwrap();
        assert_eq!(state.list_user_pins(Some("soak_days")).unwrap().len(), 1);
        assert_eq!(state.prune_expired_pins(3000).unwrap(), 1);
        assert!(state.list_user_pins(None).unwrap().is_empty());

        // 5. Media cache LRU eviction respects pin_count
        for (i, (key, ts, bytes, pinned)) in [
            ("k1", 100, 1000, 0),
            ("k2", 200, 1000, 1), // pinned!
            ("k3", 300, 1000, 0),
        ]
        .into_iter()
        .enumerate()
        {
            state
                .upsert_media_entry(&MediaCacheEntry {
                    cache_key: key.to_string(),
                    url: format!("https://example.org/{i}.png"),
                    app_id_hint: None,
                    media_kind: "icon".to_string(),
                    rel_path: format!("aa/{key}.webp"),
                    mime_type: "image/webp".to_string(),
                    width: 128,
                    height: 128,
                    scale_factor: 2,
                    bytes_on_disk: bytes,
                    etag: None,
                    last_accessed_at: ts,
                    created_at: ts,
                    pin_count: pinned,
                    http_status: 200,
                    negative_expires_at: 0,
                })
                .unwrap();
        }
        assert_eq!(state.media_total_bytes().unwrap(), 3000);
        let evicted = state.evict_media_lru(1500).unwrap();
        assert_eq!(evicted.len(), 2);
        assert_eq!(evicted[0].cache_key, "k1");
        assert_eq!(evicted[1].cache_key, "k3");
        assert!(state.get_media_entry("k2").unwrap().is_some());

        // 6. Coexistence backup preserves original value (INSERT OR IGNORE)
        state
            .save_coexistence_backup("gnome-software.service", "enabled", 2000)
            .unwrap();
        state
            .save_coexistence_backup("gnome-software.service", "masked", 3000)
            .unwrap();
        assert_eq!(
            state
                .get_coexistence_backup("gnome-software.service")
                .unwrap()
                .unwrap()
                .orig_value,
            "enabled"
        );
    }

    #[test]
    fn test_category_showcases_and_home_cache_category_backfill() {
        let dir = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(dir.path());
        let mut builder = CatalogBuilder::begin(&paths).unwrap();

        let mut g1 = sample_app("org.game.One", "Game One", true);
        g1.categories = vec!["Game".into()];
        g1.icon_local_path = Some("/tmp/game1.png".into());
        g1.popularity_score = 95.0;
        let g1_id = builder.insert_app(&g1).unwrap();

        let mut d1 = sample_app("org.dev.One", "Dev One", false);
        d1.categories = vec!["Development".into()];
        d1.icon_local_path = Some("/tmp/dev1.png".into());
        d1.popularity_score = 90.0;
        builder.insert_app(&d1).unwrap();

        // Multi-tagged app claiming both buckets shouldn't displace unique previews
        let mut spam = sample_app("org.multi.Spam", "Multi App", true);
        spam.categories = vec!["Game".into(), "Development".into()];
        spam.icon_local_path = Some("/tmp/spam.png".into());
        spam.popularity_score = 999.0;
        builder.insert_app(&spam).unwrap();

        // Simulate older home_cache JSON without categories field
        let stale_json = serde_json::json!({
            "app_id": g1_id,
            "canonical_id": "org.game.One",
            "app_kind": "desktop",
            "display_name": "Game One",
            "summary": "Game One summary",
            "icon_local_path": "/tmp/game1.png",
            "icon_remote_url": null,
            "accent_color_hex": null,
            "trust_tier": "Tier1OfficialOrVerifiedFoss",
            "is_verified": true,
            "is_foss": true,
            "primary_source": "Flathub",
            "source_count": 1,
            "installed": true
        });
        builder
            .conn
            .execute(
                "INSERT INTO home_cache (section_key, locale_tag, rank_order, app_id, payload_json, generated_at)
                 VALUES ('featured', 'C', 0, ?1, ?2, 1000)",
                params![g1_id, stale_json.to_string()],
            )
            .unwrap();

        builder.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let home = db.get_home_section("featured", "C").unwrap();
        assert_eq!(home.len(), 1);
        assert_eq!(home[0].categories, vec!["Game"]);

        let showcases = db.list_category_showcases(false).unwrap();
        assert_eq!(showcases.len(), 2);
        assert_eq!(showcases[0].id, "games");
        assert_eq!(showcases[0].count, 2);
        assert_eq!(showcases[0].previews[0].canonical_id, "org.game.One");
        assert_eq!(showcases[1].id, "development");
        assert_eq!(showcases[1].count, 2);
        assert_eq!(showcases[1].previews[0].canonical_id, "org.dev.One");
    }

    #[test]
    fn catalog_stats_installed_count_excludes_runtimes_and_libraries() {
        let dir = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(dir.path());
        let mut builder = CatalogBuilder::begin(&paths).unwrap();

        let mut desktop = sample_app("org.example.Desktop", "Desktop App", true);
        desktop.app_kind = AppKind::Desktop;
        builder.insert_app(&desktop).unwrap();

        let mut addon = sample_app("org.example.Addon", "Addon", true);
        addon.app_kind = AppKind::Addon;
        builder.insert_app(&addon).unwrap();

        let mut runtime = sample_app("org.freedesktop.Platform", "Runtime", true);
        runtime.app_kind = AppKind::Runtime;
        builder.insert_app(&runtime).unwrap();

        let mut library = sample_app("org.example.Library", "Library", true);
        library.app_kind = AppKind::Library;
        builder.insert_app(&library).unwrap();

        let mut uninstalled = sample_app("org.example.Uninstalled", "Uninstalled", false);
        uninstalled.app_kind = AppKind::Desktop;
        builder.insert_app(&uninstalled).unwrap();

        builder.finish().unwrap();

        let db = CatalogDb::open_current(&paths).unwrap();
        let stats = db.catalog_stats().unwrap();
        assert_eq!(stats.apps_count, 5);
        // Desktop + addon only; installed runtime and library rows are excluded.
        assert_eq!(stats.installed_apps_count, 2);
        // list_installed_apps still returns every installed row for other consumers.
        assert_eq!(db.list_installed_apps().unwrap().len(), 4);
    }

    #[test]
    fn get_binaries_for_app_dedupes_identical_binary_rows_across_packages() {
        let dir = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(dir.path());
        let mut builder = CatalogBuilder::begin(&paths).unwrap();

        let app_id = builder
            .insert_app(&sample_app("com.helix_editor.Helix", "Helix", true))
            .unwrap();

        let make_pkg = |origin: &str, pkg_name: &str| PackageRecord {
            package_id: 0,
            app_id,
            source_kind: SourceKind::Flatpak,
            origin: origin.to_string(),
            pkg_name: pkg_name.to_string(),
            pkg_name_norm: pkg_name.to_ascii_lowercase(),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: format!("app/{pkg_name}/x86_64/stable"),
            is_installed: false,
            installed_evr: None,
            available_evr: Some("1.0".to_string()),
            has_update: false,
            install_reason: "available".to_string(),
            download_bytes: 0,
            install_bytes: 0,
            license_spdx: None,
            summary: String::new(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        };

        let pkg1 = builder
            .insert_package(&make_pkg("flathub", "com.helix_editor.Helix"))
            .unwrap();
        let pkg2 = builder
            .insert_package(&make_pkg("fedora", "com.helix_editor.Helix"))
            .unwrap();

        // Same binary duplicated across two package rows: non-primary first, primary second.
        builder
            .insert_binary(&BinaryRecord {
                bin_name: "hx".to_string(),
                full_path: "/usr/bin/hx".to_string(),
                package_id: pkg1,
                app_id,
                is_primary: false,
            })
            .unwrap();
        builder
            .insert_binary(&BinaryRecord {
                bin_name: "hx".to_string(),
                full_path: "/usr/bin/hx".to_string(),
                package_id: pkg2,
                app_id,
                is_primary: true,
            })
            .unwrap();
        // A distinct binary must still be returned.
        builder
            .insert_binary(&BinaryRecord {
                bin_name: "helix".to_string(),
                full_path: "/usr/bin/helix".to_string(),
                package_id: pkg1,
                app_id,
                is_primary: false,
            })
            .unwrap();

        builder.finish().unwrap();
        let db = CatalogDb::open_current(&paths).unwrap();
        let bins = db.get_binaries_for_app(app_id).unwrap();

        assert_eq!(bins.len(), 2);
        assert_eq!(bins[0].bin_name, "hx");
        assert_eq!(bins[0].full_path, "/usr/bin/hx");
        assert!(bins[0].is_primary, "deduped row keeps MAX(is_primary)");
        assert_eq!(bins[0].package_id, pkg1.min(pkg2));
        assert_eq!(bins[1].bin_name, "helix");
        assert_eq!(bins[1].full_path, "/usr/bin/helix");
        assert!(!bins[1].is_primary);
        assert_eq!(bins[1].package_id, pkg1);
    }
}
