// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded 256 MiB Disk LRU cache (SQLite `media_cache` + atomic sharded WebP files)
//! and 32 MiB byte-accounted RGBA texture cache (12 MiB icons + 20 MiB screenshots).

use crate::MediaError;
use boreal_core::BorealPaths;
use bytes::Bytes;
use lru::LruCache;
use rusqlite::{Connection, OptionalExtension, params};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::NamedTempFile;

/// Disk cache eviction trigger high watermark (`256 MiB`).
pub const DEFAULT_DISK_HIGH_WATERMARK_BYTES: u64 = 256 * 1024 * 1024;
/// Disk cache eviction target low watermark (`204 MiB`, ~80% hysteresis).
pub const DEFAULT_DISK_LOW_WATERMARK_BYTES: u64 = 204 * 1024 * 1024;
/// Maximum total disk bytes that may be pinned (`32 MiB`, e.g. Frame-1 `home_cache` icons).
pub const DEFAULT_MAX_PINNED_BYTES: u64 = 32 * 1024 * 1024;
/// Default backoff duration for cached 404 / missing remote media (`6 hours`).
pub const DEFAULT_NEGATIVE_CACHE_TTL_SECS: i64 = 6 * 60 * 60;

/// In-RAM decoded RGBA icon pool hard cap (`12 MiB`).
pub const DEFAULT_ICON_POOL_BYTES: usize = 12 * 1024 * 1024;
/// In-RAM decoded RGBA screenshot/banner pool hard cap (`20 MiB`).
pub const DEFAULT_SCREENSHOT_POOL_BYTES: usize = 20 * 1024 * 1024;

/// Media category matching SQLite `media_cache.media_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MediaKind {
    Icon,
    Screenshot,
    Banner,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Screenshot => "screenshot",
            Self::Banner => "banner",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "icon" => Some(Self::Icon),
            "screenshot" => Some(Self::Screenshot),
            "banner" => Some(Self::Banner),
            _ => None,
        }
    }
}

/// Deterministic content-addressed cache key:
/// `BLAKE3(url|w|h|scale|kind)` truncated to 128 bits (32 lowercase hex chars),
/// stored on disk at `<2-hex>/<key>.webp`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MediaCacheKey(String);

impl MediaCacheKey {
    /// Compute the canonical 32-char hex BLAKE3 key for `(url, width, height, scale_factor, kind)`.
    pub fn new(url: &str, width: u32, height: u32, scale_factor: u32, kind: MediaKind) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(url.as_bytes());
        hasher.update(b"|");
        hasher.update(width.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(height.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(scale_factor.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(kind.as_str().as_bytes());
        let hash = hasher.finalize();
        // 16 bytes -> 32 lowercase hex characters.
        let mut hex = String::with_capacity(32);
        for byte in &hash.as_bytes()[..16] {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Self(hex)
    }

    /// Reconstruct a key from an existing 32-character lowercase hex string.
    pub fn from_hex(key: impl Into<String>) -> Result<Self, MediaError> {
        let key = key.into();
        if key.len() != 32
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(MediaError::InvalidCacheKey(key));
        }
        Ok(Self(key))
    }

    /// Return the 32-char lowercase hex identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return the 2-character shard prefix directory name.
    pub fn shard_prefix(&self) -> &str {
        &self.0[..2]
    }

    /// Sharded WebP relative path `<2-hex>/<key>.webp`.
    pub fn rel_path(&self) -> String {
        format!("{}/{}.webp", self.shard_prefix(), self.0)
    }

    /// Sharded relative path for an allowed MIME type (`image/webp`, `image/png`, `image/svg+xml`).
    pub fn rel_path_for_mime(&self, mime_type: &str) -> String {
        let ext = match mime_type {
            "image/png" => "png",
            "image/svg+xml" => "svg",
            _ => "webp",
        };
        format!("{}/{}.{ext}", self.shard_prefix(), self.0)
    }
}

impl fmt::Display for MediaCacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Configuration for [`DiskMediaCache`].
#[derive(Debug, Clone)]
pub struct DiskCacheConfig {
    pub cache_dir: PathBuf,
    pub state_db_path: PathBuf,
    pub high_watermark_bytes: u64,
    pub low_watermark_bytes: u64,
    pub max_pinned_bytes: u64,
    pub negative_ttl_secs: i64,
}

impl DiskCacheConfig {
    /// Construct default configuration from canonical [`BorealPaths`].
    pub fn from_paths(paths: &BorealPaths) -> Self {
        Self {
            cache_dir: paths.media_cache_dir(),
            state_db_path: paths.state_db(),
            high_watermark_bytes: DEFAULT_DISK_HIGH_WATERMARK_BYTES,
            low_watermark_bytes: DEFAULT_DISK_LOW_WATERMARK_BYTES,
            max_pinned_bytes: DEFAULT_MAX_PINNED_BYTES,
            negative_ttl_secs: DEFAULT_NEGATIVE_CACHE_TTL_SECS,
        }
    }

    /// Construct configuration with custom eviction and pin limits (ideal for tests).
    pub fn with_limits(
        cache_dir: PathBuf,
        state_db_path: PathBuf,
        high_watermark_bytes: u64,
        low_watermark_bytes: u64,
        max_pinned_bytes: u64,
    ) -> Self {
        Self {
            cache_dir,
            state_db_path,
            high_watermark_bytes,
            low_watermark_bytes: low_watermark_bytes.min(high_watermark_bytes),
            max_pinned_bytes,
            negative_ttl_secs: DEFAULT_NEGATIVE_CACHE_TTL_SECS,
        }
    }
}

impl Default for DiskCacheConfig {
    fn default() -> Self {
        Self::from_paths(&BorealPaths::resolve())
    }
}

/// Metadata for a cached media file persisted on disk and tracked in `state.db`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedMediaEntry {
    pub cache_key: MediaCacheKey,
    pub url: String,
    pub app_id_hint: Option<String>,
    pub media_kind: MediaKind,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub scale_factor: u32,
    pub bytes_on_disk: u64,
    pub etag: Option<String>,
    pub last_accessed_at: i64,
    pub created_at: i64,
    pub pin_count: i64,
}

/// Result of querying [`DiskMediaCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskCacheLookup {
    /// Positive hit with verified file on disk.
    Hit(Box<CachedMediaEntry>),
    /// Active negative-cache backoff entry (e.g. HTTP 404 within 6h TTL).
    NegativeHit { http_status: u16, expires_at: i64 },
    /// Cache miss (or expired negative entry / missing backing file).
    Miss,
}

/// Request payload for inserting a transcoded media file into [`DiskMediaCache`].
#[derive(Debug, Clone)]
pub struct DiskPutRequest<'a> {
    pub key: &'a MediaCacheKey,
    pub url: &'a str,
    pub app_id_hint: Option<&'a str>,
    pub media_kind: MediaKind,
    pub mime_type: &'a str,
    pub width: u32,
    pub height: u32,
    pub scale_factor: u32,
    pub etag: Option<&'a str>,
    pub bytes: &'a [u8],
    pub pinned: bool,
}

/// Summary of an LRU eviction sweep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvictionStats {
    pub evicted_entries: usize,
    pub evicted_bytes: u64,
    pub remaining_bytes: u64,
}

/// Snapshot of disk cache utilization and configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskCacheStats {
    pub total_bytes: u64,
    pub pinned_bytes: u64,
    pub unpinned_bytes: u64,
    pub entry_count: usize,
    pub pinned_count: usize,
    pub negative_count: usize,
    pub high_watermark_bytes: u64,
    pub low_watermark_bytes: u64,
    pub max_pinned_bytes: u64,
}

/// Bounded disk LRU cache managing `$XDG_CACHE_HOME/boreal/media/` with atomic
/// temp+rename writes and SQLite `state.db::media_cache` persistence.
pub struct DiskMediaCache {
    config: DiskCacheConfig,
    conn: Mutex<Connection>,
}

impl DiskMediaCache {
    /// Open or initialize the disk media cache and its SQLite `media_cache` table.
    pub fn open(config: DiskCacheConfig) -> Result<Self, MediaError> {
        fs::create_dir_all(&config.cache_dir)?;
        set_owner_only_dir_perms(&config.cache_dir);

        if let Some(parent) = config.state_db_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(&config.state_db_path)?;
        conn.execute_batch(
            "PRAGMA trusted_schema = OFF;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;
             PRAGMA mmap_size = 8388608;
             PRAGMA cache_size = -2000;
             PRAGMA busy_timeout = 5000;",
        )?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS media_cache (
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

            CREATE INDEX IF NOT EXISTS idx_media_cache_lru
                ON media_cache (pin_count, last_accessed_at, created_at);",
        )?;

        Ok(Self {
            config,
            conn: Mutex::new(conn),
        })
    }

    /// Open using default XDG [`BorealPaths`].
    pub fn open_default() -> Result<Self, MediaError> {
        Self::open(DiskCacheConfig::default())
    }

    /// Return the active cache configuration.
    pub fn config(&self) -> &DiskCacheConfig {
        &self.config
    }

    /// Look up `key` at the current system timestamp, touching `last_accessed_at` on hit.
    pub fn get(&self, key: &MediaCacheKey) -> Result<DiskCacheLookup, MediaError> {
        self.get_at(key, now_unix_secs())
    }

    /// Look up `key` at an explicit Unix timestamp (seconds), enabling deterministic
    /// LRU and negative-cache expiry tests.
    pub fn get_at(
        &self,
        key: &MediaCacheKey,
        now_secs: i64,
    ) -> Result<DiskCacheLookup, MediaError> {
        let conn = self.lock_conn();
        let row = conn
            .query_row(
                "SELECT url, app_id_hint, media_kind, rel_path, mime_type, width, height,
                        scale_factor, bytes_on_disk, etag, last_accessed_at, created_at,
                        pin_count, http_status, negative_expires_at
                 FROM media_cache
                 WHERE cache_key = ?1",
                params![key.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, i64>(12)?,
                        row.get::<_, i64>(13)?,
                        row.get::<_, i64>(14)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            url,
            app_id_hint,
            media_kind_str,
            rel_path,
            mime_type,
            width,
            height,
            scale_factor,
            bytes_on_disk,
            etag,
            _last_accessed_at,
            created_at,
            pin_count,
            http_status,
            negative_expires_at,
        )) = row
        else {
            return Ok(DiskCacheLookup::Miss);
        };

        // Negative cache entry (404/410 backoff).
        if negative_expires_at > 0 {
            if now_secs < negative_expires_at {
                return Ok(DiskCacheLookup::NegativeHit {
                    http_status: http_status.clamp(0, u16::MAX as i64) as u16,
                    expires_at: negative_expires_at,
                });
            }
            // Expired: purge row and report Miss.
            conn.execute(
                "DELETE FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
            )?;
            return Ok(DiskCacheLookup::Miss);
        }

        let abs_path = self.config.cache_dir.join(&rel_path);
        if !abs_path.is_file() {
            // File disappeared externally; remove stale index row.
            conn.execute(
                "DELETE FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
            )?;
            return Ok(DiskCacheLookup::Miss);
        }

        conn.execute(
            "UPDATE media_cache SET last_accessed_at = ?1 WHERE cache_key = ?2",
            params![now_secs, key.as_str()],
        )?;

        let media_kind = MediaKind::parse_str(&media_kind_str).unwrap_or(MediaKind::Icon);
        Ok(DiskCacheLookup::Hit(Box::new(CachedMediaEntry {
            cache_key: key.clone(),
            url,
            app_id_hint,
            media_kind,
            rel_path,
            abs_path,
            mime_type,
            width: width.max(0) as u32,
            height: height.max(0) as u32,
            scale_factor: scale_factor.max(1) as u32,
            bytes_on_disk: bytes_on_disk.max(0) as u64,
            etag,
            last_accessed_at: now_secs,
            created_at,
            pin_count,
        })))
    }

    /// Atomically write media bytes to disk and record/update SQLite metadata,
    /// triggering hysteresis LRU eviction if the high watermark is exceeded.
    pub fn put(&self, req: &DiskPutRequest<'_>) -> Result<CachedMediaEntry, MediaError> {
        self.put_at(req, now_unix_secs())
    }

    /// Atomically store media bytes at an explicit Unix timestamp (seconds).
    pub fn put_at(
        &self,
        req: &DiskPutRequest<'_>,
        now_secs: i64,
    ) -> Result<CachedMediaEntry, MediaError> {
        validate_mime_type(req.mime_type)?;
        let rel_path = req.key.rel_path_for_mime(req.mime_type);
        let shard_dir = self.config.cache_dir.join(req.key.shard_prefix());
        let abs_path = self.config.cache_dir.join(&rel_path);
        let bytes_len = req.bytes.len() as u64;

        // Validate pinned quota BEFORE writing to disk if caller requests pinning.
        {
            let conn = self.lock_conn();
            let existing: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT pin_count, bytes_on_disk FROM media_cache WHERE cache_key = ?1",
                    params![req.key.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            let existing_pin_count = existing.map(|(p, _)| p).unwrap_or(0);
            let existing_bytes = existing.map(|(_, b)| b.max(0) as u64).unwrap_or(0);
            let will_be_pinned = req.pinned || existing_pin_count > 0;

            if will_be_pinned {
                let current_pinned = query_pinned_bytes(&conn)?;
                let adjusted_pinned = if existing_pin_count > 0 {
                    current_pinned.saturating_sub(existing_bytes)
                } else {
                    current_pinned
                };
                if adjusted_pinned.saturating_add(bytes_len) > self.config.max_pinned_bytes {
                    return Err(MediaError::PinnedQuotaExceeded {
                        current_bytes: adjusted_pinned,
                        needed_bytes: bytes_len,
                        max_bytes: self.config.max_pinned_bytes,
                    });
                }
            }
        }

        // Atomic temp-file write + persist (rename) inside the shard directory.
        fs::create_dir_all(&shard_dir)?;
        let mut tmp = NamedTempFile::new_in(&shard_dir)?;
        tmp.write_all(req.bytes)?;
        tmp.flush()?;
        tmp.persist(&abs_path)
            .map_err(|e| MediaError::Io(e.error))?;

        let mut conn = self.lock_conn();
        let old_rel_path: Option<String> = conn
            .query_row(
                "SELECT rel_path FROM media_cache WHERE cache_key = ?1",
                params![req.key.as_str()],
                |r| r.get(0),
            )
            .optional()?;

        let initial_pin_count: i64 = if req.pinned { 1 } else { 0 };
        conn.execute(
            "INSERT INTO media_cache (
                cache_key, url, app_id_hint, media_kind, rel_path, mime_type,
                width, height, scale_factor, bytes_on_disk, etag,
                last_accessed_at, created_at, pin_count, http_status, negative_expires_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, 200, 0
            )
            ON CONFLICT(cache_key) DO UPDATE SET
                url = excluded.url,
                app_id_hint = COALESCE(excluded.app_id_hint, media_cache.app_id_hint),
                media_kind = excluded.media_kind,
                rel_path = excluded.rel_path,
                mime_type = excluded.mime_type,
                width = excluded.width,
                height = excluded.height,
                scale_factor = excluded.scale_factor,
                bytes_on_disk = excluded.bytes_on_disk,
                etag = excluded.etag,
                last_accessed_at = excluded.last_accessed_at,
                pin_count = CASE
                    WHEN excluded.pin_count > 0 AND media_cache.pin_count = 0 THEN 1
                    ELSE media_cache.pin_count
                END,
                http_status = 200,
                negative_expires_at = 0",
            params![
                req.key.as_str(),
                req.url,
                req.app_id_hint,
                req.media_kind.as_str(),
                &rel_path,
                req.mime_type,
                req.width as i64,
                req.height as i64,
                req.scale_factor.max(1) as i64,
                bytes_len as i64,
                req.etag,
                now_secs,
                now_secs,
                initial_pin_count,
            ],
        )?;

        // Clean up stale file if the relative path changed (e.g. previous negative sentinel or MIME change).
        if let Some(prev) = old_rel_path
            && prev != rel_path
            && !prev.starts_with("neg/")
        {
            let _ = fs::remove_file(self.config.cache_dir.join(prev));
        }

        let (created_at, pin_count): (i64, i64) = conn.query_row(
            "SELECT created_at, pin_count FROM media_cache WHERE cache_key = ?1",
            params![req.key.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        let _ = evict_locked(&mut conn, &self.config)?;

        Ok(CachedMediaEntry {
            cache_key: req.key.clone(),
            url: req.url.to_string(),
            app_id_hint: req.app_id_hint.map(ToString::to_string),
            media_kind: req.media_kind,
            rel_path,
            abs_path,
            mime_type: req.mime_type.to_string(),
            width: req.width,
            height: req.height,
            scale_factor: req.scale_factor.max(1),
            bytes_on_disk: bytes_len,
            etag: req.etag.map(ToString::to_string),
            last_accessed_at: now_secs,
            created_at,
            pin_count,
        })
    }

    /// Record a negative-cache entry (e.g. HTTP 404) with the configured 6h TTL backoff.
    pub fn put_negative(
        &self,
        key: &MediaCacheKey,
        url: &str,
        media_kind: MediaKind,
        app_id_hint: Option<&str>,
        http_status: u16,
    ) -> Result<i64, MediaError> {
        self.put_negative_at(
            key,
            url,
            media_kind,
            app_id_hint,
            http_status,
            now_unix_secs(),
            self.config.negative_ttl_secs,
        )
    }

    /// Record a negative-cache entry with explicit timestamp and TTL (seconds).
    #[allow(clippy::too_many_arguments)]
    pub fn put_negative_at(
        &self,
        key: &MediaCacheKey,
        url: &str,
        media_kind: MediaKind,
        app_id_hint: Option<&str>,
        http_status: u16,
        now_secs: i64,
        ttl_secs: i64,
    ) -> Result<i64, MediaError> {
        let expires_at = now_secs.saturating_add(ttl_secs.max(1));
        let sentinel_rel_path = format!("neg/{}", key.as_str());
        let conn = self.lock_conn();

        // Remove any prior on-disk file if overwriting a previously positive entry.
        let prev_rel: Option<String> = conn
            .query_row(
                "SELECT rel_path FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
                |r| r.get(0),
            )
            .optional()?;

        conn.execute(
            "INSERT INTO media_cache (
                cache_key, url, app_id_hint, media_kind, rel_path, mime_type,
                width, height, scale_factor, bytes_on_disk, etag,
                last_accessed_at, created_at, pin_count, http_status, negative_expires_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, 'image/webp',
                0, 0, 1, 0, NULL,
                ?6, ?6, 0, ?7, ?8
            )
            ON CONFLICT(cache_key) DO UPDATE SET
                url = excluded.url,
                app_id_hint = COALESCE(excluded.app_id_hint, media_cache.app_id_hint),
                media_kind = excluded.media_kind,
                rel_path = excluded.rel_path,
                bytes_on_disk = 0,
                etag = NULL,
                last_accessed_at = excluded.last_accessed_at,
                pin_count = 0,
                http_status = excluded.http_status,
                negative_expires_at = excluded.negative_expires_at",
            params![
                key.as_str(),
                url,
                app_id_hint,
                media_kind.as_str(),
                &sentinel_rel_path,
                now_secs,
                http_status as i64,
                expires_at,
            ],
        )?;

        if let Some(prev) = prev_rel
            && !prev.starts_with("neg/")
        {
            let _ = fs::remove_file(self.config.cache_dir.join(prev));
        }

        Ok(expires_at)
    }

    /// Increment `pin_count` for `key`, enforcing `max_pinned_bytes` (`<= 32 MiB`)
    /// when transitioning from unpinned (`0`) to pinned (`1`).
    pub fn pin(&self, key: &MediaCacheKey) -> Result<i64, MediaError> {
        let conn = self.lock_conn();
        let row: Option<(i64, i64, i64)> = conn
            .query_row(
                "SELECT pin_count, bytes_on_disk, negative_expires_at
                 FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((pin_count, bytes_on_disk, negative_expires_at)) = row else {
            return Err(MediaError::NotFound(key.as_str().to_string()));
        };
        if negative_expires_at > 0 {
            return Err(MediaError::NotFound(key.as_str().to_string()));
        }

        if pin_count == 0 {
            let current_pinned = query_pinned_bytes(&conn)?;
            let needed = bytes_on_disk.max(0) as u64;
            if current_pinned.saturating_add(needed) > self.config.max_pinned_bytes {
                return Err(MediaError::PinnedQuotaExceeded {
                    current_bytes: current_pinned,
                    needed_bytes: needed,
                    max_bytes: self.config.max_pinned_bytes,
                });
            }
        }

        let new_count = pin_count.saturating_add(1);
        conn.execute(
            "UPDATE media_cache SET pin_count = ?1 WHERE cache_key = ?2",
            params![new_count, key.as_str()],
        )?;
        Ok(new_count)
    }

    /// Best-effort pin that returns `Ok(false)` instead of an error when the pinned
    /// byte cap has been reached (used by `precache_home_icons`).
    pub fn try_pin(&self, key: &MediaCacheKey) -> Result<bool, MediaError> {
        match self.pin(key) {
            Ok(_) => Ok(true),
            Err(MediaError::PinnedQuotaExceeded { .. }) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Decrement `pin_count` for `key` (clamped at `0`).
    pub fn unpin(&self, key: &MediaCacheKey) -> Result<i64, MediaError> {
        let mut conn = self.lock_conn();
        let current: Option<i64> = conn
            .query_row(
                "SELECT pin_count FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
                |r| r.get(0),
            )
            .optional()?;

        let Some(pin_count) = current else {
            return Ok(0);
        };

        let new_count = (pin_count - 1).max(0);
        conn.execute(
            "UPDATE media_cache SET pin_count = ?1 WHERE cache_key = ?2",
            params![new_count, key.as_str()],
        )?;
        // If unpinning freed evictable bytes while above high watermark, reclaim now.
        if new_count == 0 {
            let _ = evict_locked(&mut conn, &self.config)?;
        }
        Ok(new_count)
    }

    /// Remove a cache entry from SQLite and delete its backing file on disk.
    pub fn remove(&self, key: &MediaCacheKey) -> Result<bool, MediaError> {
        let conn = self.lock_conn();
        let rel_path: Option<String> = conn
            .query_row(
                "SELECT rel_path FROM media_cache WHERE cache_key = ?1",
                params![key.as_str()],
                |r| r.get(0),
            )
            .optional()?;

        let Some(rel_path) = rel_path else {
            return Ok(false);
        };

        conn.execute(
            "DELETE FROM media_cache WHERE cache_key = ?1",
            params![key.as_str()],
        )?;
        if !rel_path.starts_with("neg/") {
            let _ = fs::remove_file(self.config.cache_dir.join(rel_path));
        }
        Ok(true)
    }

    /// Run an explicit LRU eviction check (evicting unpinned entries from
    /// `high_watermark_bytes` down to `low_watermark_bytes`).
    pub fn evict_if_needed(&self) -> Result<EvictionStats, MediaError> {
        let mut conn = self.lock_conn();
        evict_locked(&mut conn, &self.config)
    }

    /// Delete all expired negative-cache rows whose `negative_expires_at <= now_secs`.
    pub fn purge_expired_negative_entries(&self, now_secs: i64) -> Result<usize, MediaError> {
        let conn = self.lock_conn();
        let removed = conn.execute(
            "DELETE FROM media_cache
             WHERE negative_expires_at > 0 AND negative_expires_at <= ?1",
            params![now_secs],
        )?;
        Ok(removed)
    }

    /// Return current disk usage and entry count telemetry.
    pub fn stats(&self) -> Result<DiskCacheStats, MediaError> {
        let conn = self.lock_conn();
        let (total_bytes, pinned_bytes, entry_count, pinned_count, negative_count): (
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT
                COALESCE(SUM(bytes_on_disk), 0),
                COALESCE(SUM(CASE WHEN pin_count > 0 THEN bytes_on_disk ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN negative_expires_at = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN pin_count > 0 AND negative_expires_at = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN negative_expires_at > 0 THEN 1 ELSE 0 END), 0)
             FROM media_cache",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;

        let total = total_bytes.max(0) as u64;
        let pinned = pinned_bytes.max(0) as u64;
        Ok(DiskCacheStats {
            total_bytes: total,
            pinned_bytes: pinned,
            unpinned_bytes: total.saturating_sub(pinned),
            entry_count: entry_count.max(0) as usize,
            pinned_count: pinned_count.max(0) as usize,
            negative_count: negative_count.max(0) as usize,
            high_watermark_bytes: self.config.high_watermark_bytes,
            low_watermark_bytes: self.config.low_watermark_bytes,
            max_pinned_bytes: self.config.max_pinned_bytes,
        })
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("disk media cache mutex poisoned")
    }
}

fn query_total_bytes(conn: &Connection) -> Result<u64, MediaError> {
    let total: i64 = conn.query_row(
        "SELECT COALESCE(SUM(bytes_on_disk), 0) FROM media_cache WHERE negative_expires_at = 0",
        [],
        |r| r.get(0),
    )?;
    Ok(total.max(0) as u64)
}

fn query_pinned_bytes(conn: &Connection) -> Result<u64, MediaError> {
    let pinned: i64 = conn.query_row(
        "SELECT COALESCE(SUM(bytes_on_disk), 0)
         FROM media_cache
         WHERE pin_count > 0 AND negative_expires_at = 0",
        [],
        |r| r.get(0),
    )?;
    Ok(pinned.max(0) as u64)
}

fn evict_locked(
    conn: &mut Connection,
    config: &DiskCacheConfig,
) -> Result<EvictionStats, MediaError> {
    let mut total_bytes = query_total_bytes(conn)?;
    if total_bytes <= config.high_watermark_bytes {
        return Ok(EvictionStats {
            evicted_entries: 0,
            evicted_bytes: 0,
            remaining_bytes: total_bytes,
        });
    }

    let target = config.low_watermark_bytes;
    let candidates: Vec<(String, String, u64)> = {
        let mut stmt = conn.prepare(
            "SELECT cache_key, rel_path, bytes_on_disk
             FROM media_cache
             WHERE pin_count = 0 AND negative_expires_at = 0 AND bytes_on_disk > 0
             ORDER BY last_accessed_at ASC, created_at ASC, cache_key ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let mut to_evict: Vec<(String, String, u64)> = Vec::new();
    let mut evicted_bytes = 0u64;

    for candidate in candidates {
        if total_bytes <= target {
            break;
        }
        total_bytes = total_bytes.saturating_sub(candidate.2);
        evicted_bytes = evicted_bytes.saturating_add(candidate.2);
        to_evict.push(candidate);
    }

    if to_evict.is_empty() {
        return Ok(EvictionStats {
            evicted_entries: 0,
            evicted_bytes: 0,
            remaining_bytes: total_bytes,
        });
    }

    let tx = conn.transaction()?;
    {
        let mut del_stmt = tx.prepare("DELETE FROM media_cache WHERE cache_key = ?1")?;
        for (key, _, _) in &to_evict {
            del_stmt.execute(params![key])?;
        }
    }
    tx.commit()?;

    for (_, rel_path, _) in &to_evict {
        if !rel_path.starts_with("neg/") {
            let _ = fs::remove_file(config.cache_dir.join(rel_path));
        }
    }

    Ok(EvictionStats {
        evicted_entries: to_evict.len(),
        evicted_bytes,
        remaining_bytes: total_bytes,
    })
}

fn validate_mime_type(mime_type: &str) -> Result<(), MediaError> {
    match mime_type {
        "image/webp" | "image/png" | "image/svg+xml" => Ok(()),
        other => Err(MediaError::UnsupportedFormat(other.to_string())),
    }
}

fn set_owner_only_dir_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

pub(crate) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ============================================================================
// 32 MiB Byte-Accounted RGBA Texture Cache (12 MiB icons + 20 MiB screenshots)
// ============================================================================

/// Tightly-packed RGBA8 decoded pixel buffer ready for zero-copy upload to
/// `gdk::MemoryTexture` (`width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Bytes,
}

impl DecodedImage {
    /// Construct a validated [`DecodedImage`], verifying exact `width * height * 4` RGBA length.
    pub fn new(width: u32, height: u32, rgba: Bytes) -> Result<Self, MediaError> {
        if width == 0 || height == 0 {
            return Err(MediaError::InvalidImage(
                "decoded image has zero width or height".to_string(),
            ));
        }
        let expected = Self::rgba_byte_len(width, height)?;
        if rgba.len() != expected {
            return Err(MediaError::InvalidImage(format!(
                "RGBA buffer length mismatch: got {} bytes, expected {expected} ({width}x{height}x4)",
                rgba.len()
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Compute exact RGBA byte count (`width * height * 4`) with overflow checks.
    pub fn rgba_byte_len(width: u32, height: u32) -> Result<usize, MediaError> {
        (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                MediaError::InvalidImage(format!("RGBA byte size overflow for {width}x{height}"))
            })
    }

    /// Exact accounted RGBA size in bytes (`width * height * 4`).
    pub fn byte_size(&self) -> usize {
        (self.width as usize) * (self.height as usize) * 4
    }
}

/// Telemetry snapshot for [`DecodedImageCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureCacheStats {
    pub icon_bytes: usize,
    pub icon_cap_bytes: usize,
    pub icon_entries: usize,
    pub screenshot_bytes: usize,
    pub screenshot_cap_bytes: usize,
    pub screenshot_entries: usize,
    pub total_bytes: usize,
    pub total_cap_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

struct ByteBoundedPool {
    lru: LruCache<MediaCacheKey, DecodedImage>,
    current_bytes: usize,
    max_bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl ByteBoundedPool {
    fn new(max_bytes: usize) -> Self {
        Self {
            lru: LruCache::unbounded(),
            current_bytes: 0,
            max_bytes,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn get(&mut self, key: &MediaCacheKey) -> Option<DecodedImage> {
        if let Some(img) = self.lru.get(key) {
            self.hits += 1;
            Some(img.clone())
        } else {
            self.misses += 1;
            None
        }
    }

    fn insert(&mut self, key: MediaCacheKey, image: DecodedImage) -> bool {
        let item_bytes = image.byte_size();
        if item_bytes > self.max_bytes {
            return false;
        }

        // Remove any prior version of this key first so accounting stays exact.
        if let Some(old) = self.lru.pop(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(old.byte_size());
        }

        while self.current_bytes.saturating_add(item_bytes) > self.max_bytes {
            let Some((_, evicted)) = self.lru.pop_lru() else {
                break;
            };
            self.current_bytes = self.current_bytes.saturating_sub(evicted.byte_size());
            self.evictions += 1;
        }

        self.lru.put(key, image);
        self.current_bytes = self.current_bytes.saturating_add(item_bytes);
        debug_assert!(self.current_bytes <= self.max_bytes);
        true
    }

    fn remove(&mut self, key: &MediaCacheKey) -> Option<DecodedImage> {
        let popped = self.lru.pop(key)?;
        self.current_bytes = self.current_bytes.saturating_sub(popped.byte_size());
        Some(popped)
    }

    fn clear(&mut self) {
        self.lru.clear();
        self.current_bytes = 0;
    }
}

struct DecodedPools {
    icons: ByteBoundedPool,
    screenshots: ByteBoundedPool,
}

/// Byte-accounted RAM texture cache split into two isolated pools:
/// - **Icon pool:** `12 MiB` hard cap ([`DEFAULT_ICON_POOL_BYTES`])
/// - **Screenshot / banner pool:** `20 MiB` hard cap ([`DEFAULT_SCREENSHOT_POOL_BYTES`])
/// - **Combined hard cap:** `32 MiB` exact `width * height * 4` RGBA bytes.
pub struct DecodedImageCache {
    pools: Mutex<DecodedPools>,
}

impl DecodedImageCache {
    /// Create a texture cache with the default 12 MiB icon + 20 MiB screenshot (32 MiB total) caps.
    pub fn new() -> Self {
        Self::with_caps(DEFAULT_ICON_POOL_BYTES, DEFAULT_SCREENSHOT_POOL_BYTES)
    }

    /// Create a texture cache with custom pool byte caps (useful for unit tests).
    pub fn with_caps(icon_cap_bytes: usize, screenshot_cap_bytes: usize) -> Self {
        Self {
            pools: Mutex::new(DecodedPools {
                icons: ByteBoundedPool::new(icon_cap_bytes),
                screenshots: ByteBoundedPool::new(screenshot_cap_bytes),
            }),
        }
    }

    /// Retrieve an RGBA image from the pool corresponding to `kind`, promoting it to MRU.
    pub fn get(&self, kind: MediaKind, key: &MediaCacheKey) -> Option<DecodedImage> {
        let mut pools = self
            .pools
            .lock()
            .expect("decoded image cache mutex poisoned");
        match kind {
            MediaKind::Icon => pools.icons.get(key),
            MediaKind::Screenshot | MediaKind::Banner => pools.screenshots.get(key),
        }
    }

    /// Insert an RGBA image into the pool corresponding to `kind`.
    /// Returns `false` if the single image exceeds that pool's total byte capacity.
    pub fn insert(&self, kind: MediaKind, key: MediaCacheKey, image: DecodedImage) -> bool {
        let mut pools = self
            .pools
            .lock()
            .expect("decoded image cache mutex poisoned");
        match kind {
            MediaKind::Icon => pools.icons.insert(key, image),
            MediaKind::Screenshot | MediaKind::Banner => pools.screenshots.insert(key, image),
        }
    }

    /// Remove an entry from the pool corresponding to `kind`.
    pub fn remove(&self, kind: MediaKind, key: &MediaCacheKey) -> Option<DecodedImage> {
        let mut pools = self
            .pools
            .lock()
            .expect("decoded image cache mutex poisoned");
        match kind {
            MediaKind::Icon => pools.icons.remove(key),
            MediaKind::Screenshot | MediaKind::Banner => pools.screenshots.remove(key),
        }
    }

    /// Clear both icon and screenshot pools immediately.
    pub fn clear(&self) {
        let mut pools = self
            .pools
            .lock()
            .expect("decoded image cache mutex poisoned");
        pools.icons.clear();
        pools.screenshots.clear();
    }

    /// Snapshot current byte utilization and hit/miss/eviction metrics.
    pub fn stats(&self) -> TextureCacheStats {
        let pools = self
            .pools
            .lock()
            .expect("decoded image cache mutex poisoned");
        TextureCacheStats {
            icon_bytes: pools.icons.current_bytes,
            icon_cap_bytes: pools.icons.max_bytes,
            icon_entries: pools.icons.lru.len(),
            screenshot_bytes: pools.screenshots.current_bytes,
            screenshot_cap_bytes: pools.screenshots.max_bytes,
            screenshot_entries: pools.screenshots.lru.len(),
            total_bytes: pools.icons.current_bytes + pools.screenshots.current_bytes,
            total_cap_bytes: pools.icons.max_bytes + pools.screenshots.max_bytes,
            hits: pools.icons.hits + pools.screenshots.hits,
            misses: pools.icons.misses + pools.screenshots.misses,
            evictions: pools.icons.evictions + pools.screenshots.evictions,
        }
    }
}

impl Default for DecodedImageCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_solid_decoded(w: u32, h: u32, fill: u8) -> DecodedImage {
        let len = (w as usize) * (h as usize) * 4;
        DecodedImage::new(w, h, Bytes::from(vec![fill; len])).unwrap()
    }

    #[test]
    fn media_cache_key_is_32_hex_and_sharded() {
        let k1 = MediaCacheKey::new("https://dl.flathub.org/a.png", 128, 128, 2, MediaKind::Icon);
        let k2 = MediaCacheKey::new("https://dl.flathub.org/a.png", 64, 64, 1, MediaKind::Icon);
        let k3 = MediaCacheKey::new(
            "https://dl.flathub.org/a.png",
            128,
            128,
            2,
            MediaKind::Screenshot,
        );

        assert_eq!(k1.as_str().len(), 32);
        assert!(
            k1.as_str()
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
        assert_eq!(
            k1.rel_path(),
            format!("{}/{}.webp", &k1.as_str()[..2], k1.as_str())
        );
        assert_eq!(MediaCacheKey::from_hex(k1.as_str()).unwrap(), k1);
        assert!(MediaCacheKey::from_hex("../evil").is_err());
    }

    #[test]
    fn disk_cache_lru_eviction_hysteresis_and_persistence() {
        let tmp = TempDir::new().unwrap();
        // High watermark = 1000 bytes, low watermark = 800 bytes (80% hysteresis), max pinned = 400.
        let cfg = DiskCacheConfig::with_limits(
            tmp.path().join("media"),
            tmp.path().join("state.db"),
            1000,
            800,
            400,
        );
        let cache = DiskMediaCache::open(cfg.clone()).unwrap();

        let keys: Vec<MediaCacheKey> = (0..5)
            .map(|i| {
                MediaCacheKey::new(
                    &format!("https://example.org/item-{i}.png"),
                    128,
                    128,
                    2,
                    MediaKind::Icon,
                )
            })
            .collect();

        // Insert 4 items of 250 bytes each = exactly 1000 bytes (at high watermark, no eviction).
        let payload = vec![0x42u8; 250];
        for (idx, key) in keys[..4].iter().enumerate() {
            cache
                .put_at(
                    &DiskPutRequest {
                        key,
                        url: &format!("https://example.org/item-{idx}.png"),
                        app_id_hint: Some("org.example.App"),
                        media_kind: MediaKind::Icon,
                        mime_type: "image/webp",
                        width: 128,
                        height: 128,
                        scale_factor: 2,
                        etag: None,
                        bytes: &payload,
                        pinned: false,
                    },
                    100 + idx as i64,
                )
                .unwrap();
        }
        assert_eq!(cache.stats().unwrap().total_bytes, 1000);
        assert_eq!(cache.stats().unwrap().entry_count, 4);

        // Touch item 0 so item 1 & item 2 become the oldest LRU entries!
        assert!(matches!(
            cache.get_at(&keys[0], 150).unwrap(),
            DiskCacheLookup::Hit(_)
        ));

        // Insert 5th item (250 bytes -> 1250 > 1000). Hysteresis must evict down to <= 800 bytes
        // (evicting item 1 & item 2 -> 3 entries = 750 bytes remaining).
        cache
            .put_at(
                &DiskPutRequest {
                    key: &keys[4],
                    url: "https://example.org/item-4.png",
                    app_id_hint: None,
                    media_kind: MediaKind::Icon,
                    mime_type: "image/webp",
                    width: 128,
                    height: 128,
                    scale_factor: 2,
                    etag: None,
                    bytes: &payload,
                    pinned: false,
                },
                160,
            )
            .unwrap();

        let stats = cache.stats().unwrap();
        assert_eq!(stats.total_bytes, 750);
        assert_eq!(stats.entry_count, 3);
        assert!(matches!(
            cache.get_at(&keys[0], 200).unwrap(),
            DiskCacheLookup::Hit(_)
        ));
        assert_eq!(cache.get_at(&keys[1], 200).unwrap(), DiskCacheLookup::Miss);
        assert_eq!(cache.get_at(&keys[2], 200).unwrap(), DiskCacheLookup::Miss);
        assert!(matches!(
            cache.get_at(&keys[3], 200).unwrap(),
            DiskCacheLookup::Hit(_)
        ));
        assert!(matches!(
            cache.get_at(&keys[4], 200).unwrap(),
            DiskCacheLookup::Hit(_)
        ));

        // Verify persistence across reopen of state.db.
        drop(cache);
        let reopened = DiskMediaCache::open(cfg).unwrap();
        assert_eq!(reopened.stats().unwrap().total_bytes, 750);
        assert!(matches!(
            reopened.get_at(&keys[0], 210).unwrap(),
            DiskCacheLookup::Hit(_)
        ));
    }

    #[test]
    fn disk_cache_respects_pin_exemption_and_pinned_quota() {
        let tmp = TempDir::new().unwrap();
        let cfg = DiskCacheConfig::with_limits(
            tmp.path().join("media"),
            tmp.path().join("state.db"),
            1000,
            600,
            500,
        );
        let cache = DiskMediaCache::open(cfg).unwrap();

        let pinned_key = MediaCacheKey::new(
            "https://example.org/home-0.png",
            128,
            128,
            2,
            MediaKind::Icon,
        );
        let unpinned_a =
            MediaCacheKey::new("https://example.org/a.png", 128, 128, 2, MediaKind::Icon);
        let unpinned_b =
            MediaCacheKey::new("https://example.org/b.png", 128, 128, 2, MediaKind::Icon);
        let unpinned_c =
            MediaCacheKey::new("https://example.org/c.png", 128, 128, 2, MediaKind::Icon);

        let chunk = vec![0xAAu8; 400];

        // Oldest entry is pinned (400 <= 500 pinned cap).
        cache
            .put_at(
                &DiskPutRequest {
                    key: &pinned_key,
                    url: "https://example.org/home-0.png",
                    app_id_hint: Some("org.gnome.Calendar"),
                    media_kind: MediaKind::Icon,
                    mime_type: "image/webp",
                    width: 128,
                    height: 128,
                    scale_factor: 2,
                    etag: None,
                    bytes: &chunk,
                    pinned: true,
                },
                10,
            )
            .unwrap();

        // Trying to pin another 400-byte entry would hit 800 > 500 pinned quota.
        let err = cache.put_at(
            &DiskPutRequest {
                key: &unpinned_a,
                url: "https://example.org/a.png",
                app_id_hint: None,
                media_kind: MediaKind::Icon,
                mime_type: "image/webp",
                width: 128,
                height: 128,
                scale_factor: 2,
                etag: None,
                bytes: &chunk,
                pinned: true,
            },
            20,
        );
        assert!(matches!(err, Err(MediaError::PinnedQuotaExceeded { .. })));

        // Store unpinned_a (400B, t=20), unpinned_b (400B, t=30 -> total 1200 > 1000).
        // Eviction MUST keep pinned_key (oldest!) and evict unpinned_a & unpinned_b to reach <= 600.
        for (k, u, t) in [
            (&unpinned_a, "https://example.org/a.png", 20),
            (&unpinned_b, "https://example.org/b.png", 30),
        ] {
            cache
                .put_at(
                    &DiskPutRequest {
                        key: k,
                        url: u,
                        app_id_hint: None,
                        media_kind: MediaKind::Icon,
                        mime_type: "image/webp",
                        width: 128,
                        height: 128,
                        scale_factor: 2,
                        etag: None,
                        bytes: &chunk,
                        pinned: false,
                    },
                    t,
                )
                .unwrap();
        }

        // Pinned entry survived despite being the oldest!
        assert!(matches!(
            cache.get_at(&pinned_key, 40).unwrap(),
            DiskCacheLookup::Hit(ref e) if e.pin_count == 1
        ));

        // Refcount pinning: pin twice -> unpin once still pinned -> unpin twice allows eviction.
        assert_eq!(cache.pin(&pinned_key).unwrap(), 2);
        assert_eq!(cache.unpin(&pinned_key).unwrap(), 1);
        assert_eq!(cache.unpin(&pinned_key).unwrap(), 0);

        // Now inserting unpinned_c + unpinned_a (>1000) can evict the former pinned_key (t=40).
        for (k, u, t) in [
            (&unpinned_a, "https://example.org/a.png", 50),
            (&unpinned_c, "https://example.org/c.png", 60),
        ] {
            cache
                .put_at(
                    &DiskPutRequest {
                        key: k,
                        url: u,
                        app_id_hint: None,
                        media_kind: MediaKind::Icon,
                        mime_type: "image/webp",
                        width: 128,
                        height: 128,
                        scale_factor: 2,
                        etag: None,
                        bytes: &chunk,
                        pinned: false,
                    },
                    t,
                )
                .unwrap();
        }
        assert_eq!(
            cache.get_at(&pinned_key, 70).unwrap(),
            DiskCacheLookup::Miss
        );
    }

    #[test]
    fn disk_cache_negative_404_backoff_expires_after_6h() {
        let tmp = TempDir::new().unwrap();
        let cfg = DiskCacheConfig::with_limits(
            tmp.path().join("media"),
            tmp.path().join("state.db"),
            DEFAULT_DISK_HIGH_WATERMARK_BYTES,
            DEFAULT_DISK_LOW_WATERMARK_BYTES,
            DEFAULT_MAX_PINNED_BYTES,
        );
        let cache = DiskMediaCache::open(cfg).unwrap();
        let key = MediaCacheKey::new(
            "https://example.org/missing-404.png",
            480,
            270,
            1,
            MediaKind::Screenshot,
        );

        let t0 = 1_700_000_000;
        let expires = cache
            .put_negative_at(
                &key,
                "https://example.org/missing-404.png",
                MediaKind::Screenshot,
                None,
                404,
                t0,
                DEFAULT_NEGATIVE_CACHE_TTL_SECS,
            )
            .unwrap();
        assert_eq!(expires, t0 + 6 * 3600);

        // Still active at t0 + 5h59m59s.
        assert_eq!(
            cache.get_at(&key, t0 + 6 * 3600 - 1).unwrap(),
            DiskCacheLookup::NegativeHit {
                http_status: 404,
                expires_at: expires,
            }
        );

        // Expired at exactly t0 + 6h -> returns Miss and purges DB row.
        assert_eq!(
            cache.get_at(&key, t0 + 6 * 3600).unwrap(),
            DiskCacheLookup::Miss
        );
        assert_eq!(cache.stats().unwrap().negative_count, 0);
    }

    #[test]
    fn decoded_texture_cache_enforces_32_mib_split_caps_exactly() {
        let cache = DecodedImageCache::new();
        let initial = cache.stats();
        assert_eq!(initial.icon_cap_bytes, 12 * 1024 * 1024);
        assert_eq!(initial.screenshot_cap_bytes, 20 * 1024 * 1024);
        assert_eq!(initial.total_cap_bytes, 32 * 1024 * 1024);

        // Each 128x128 RGBA icon = 65,536 bytes (64 KiB). 12 MiB holds exactly 192 icons.
        // Insert 220 icons -> must evict 28 oldest and settle at exact 12 MiB.
        let mut icon_keys = Vec::new();
        for i in 0..220u32 {
            let key = MediaCacheKey::new(&format!("icon://{i}"), 128, 128, 2, MediaKind::Icon);
            assert!(cache.insert(
                MediaKind::Icon,
                key.clone(),
                make_solid_decoded(128, 128, i as u8)
            ));
            icon_keys.push(key);
        }

        let s1 = cache.stats();
        assert_eq!(s1.icon_bytes, 12 * 1024 * 1024);
        assert_eq!(s1.icon_entries, 192);
        assert_eq!(s1.evictions, 28);
        assert!(cache.get(MediaKind::Icon, &icon_keys[0]).is_none());
        assert!(cache.get(MediaKind::Icon, &icon_keys[219]).is_some());

        // Each 960x540 RGBA screenshot = 2,073,600 bytes (~1.977 MiB).
        // 20 MiB (20,971,520 bytes) holds floor(20_971_520 / 2_073_600) = 10 screenshots (20,736,000 bytes).
        // Insert 15 screenshots -> screenshot pool evicts 5 oldest AND never touches icon pool!
        let mut shot_keys = Vec::new();
        for i in 0..15u32 {
            let key =
                MediaCacheKey::new(&format!("shot://{i}"), 960, 540, 2, MediaKind::Screenshot);
            assert!(cache.insert(
                MediaKind::Screenshot,
                key.clone(),
                make_solid_decoded(960, 540, i as u8)
            ));
            shot_keys.push(key);
        }

        let s2 = cache.stats();
        assert_eq!(s2.icon_bytes, 12 * 1024 * 1024);
        assert_eq!(s2.icon_entries, 192);
        assert_eq!(s2.screenshot_entries, 10);
        assert_eq!(s2.screenshot_bytes, 10 * 960 * 540 * 4);
        assert!(s2.screenshot_bytes <= 20 * 1024 * 1024);
        assert!(s2.total_bytes <= 32 * 1024 * 1024);
        assert!(cache.get(MediaKind::Screenshot, &shot_keys[0]).is_none());
        assert!(cache.get(MediaKind::Screenshot, &shot_keys[14]).is_some());

        // Oversized single entry exceeding pool cap is rejected cleanly.
        let tiny_cache = DecodedImageCache::with_caps(1024, 1024);
        let too_big = make_solid_decoded(32, 32, 1); // 4096 bytes > 1024
        let k = MediaCacheKey::new("big", 32, 32, 1, MediaKind::Icon);
        assert!(!tiny_cache.insert(MediaKind::Icon, k, too_big));
        assert_eq!(tiny_cache.stats().total_bytes, 0);
    }
}
