// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Sandboxed media pipeline, hybrid GPU wake prevention, HTTP/2 coalescing,
//! HiDPI WebP thumbnail transcoding, and bounded disk/RAM LRU caches.

pub mod cache;
pub mod gpu;
pub mod pipeline;

pub use cache::{
    CachedMediaEntry, DEFAULT_DISK_HIGH_WATERMARK_BYTES, DEFAULT_DISK_LOW_WATERMARK_BYTES,
    DEFAULT_ICON_POOL_BYTES, DEFAULT_MAX_PINNED_BYTES, DEFAULT_NEGATIVE_CACHE_TTL_SECS,
    DEFAULT_SCREENSHOT_POOL_BYTES, DecodedImage, DecodedImageCache, DiskCacheConfig,
    DiskCacheLookup, DiskCacheStats, DiskMediaCache, DiskPutRequest, EvictionStats, MediaCacheKey,
    MediaKind, TextureCacheStats,
};
pub use gpu::{
    DEFAULT_DRM_SYSFS_PATH, DrmCardInfo, GpuRenderDecision, RuntimePowerStatus, VENDOR_AMD,
    VENDOR_INTEL, VENDOR_NVIDIA, apply_pre_gtk_gpu_policy, evaluate_gpu_policy, probe_drm_cards,
    probe_system_drm_cards,
};
pub use pipeline::{
    DEFAULT_ICON_CONCURRENCY, DEFAULT_SCREENSHOT_CONCURRENCY, FetchState, IconSearchRoot,
    LocalIconResolver, MAX_DECODE_DIMENSION, MAX_DECODED_RGBA_BYTES, MAX_DOWNLOAD_BYTES,
    MediaBucket, MediaPipeline, MediaPipelineConfig, PrecacheReport, TranscodedMedia,
    decode_and_transcode, decode_rgba_safe, validate_image_dimensions,
};

use thiserror::Error;

/// Unified error type for `boreal-media`.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("invalid media cache key: {0}")]
    InvalidCacheKey(String),

    #[error("invalid URL '{url}': {reason}")]
    InvalidUrl { url: String, reason: String },

    #[error("invalid content type '{content_type}' for media URL '{url}'")]
    InvalidContentType { url: String, content_type: String },

    #[error("download exceeded {max_bytes}-byte limit (observed {observed_bytes} bytes)")]
    DownloadTooLarge {
        max_bytes: usize,
        observed_bytes: u64,
    },

    #[error("image dimensions {width}x{height} exceed safe limit ({max_dim}x{max_dim})")]
    ImageDimensionsExceeded {
        width: u32,
        height: u32,
        max_dim: u32,
    },

    #[error("decoded RGBA buffer ({bytes} bytes) exceeds safe limit ({max_bytes} bytes)")]
    DecodedSizeExceeded { bytes: u64, max_bytes: usize },

    #[error("invalid image payload: {0}")]
    InvalidImage(String),

    #[error("unsupported media format: {0}")]
    UnsupportedFormat(String),

    #[error("HTTP {status} while fetching '{url}'")]
    HttpStatus { url: String, status: u16 },

    #[error("network error while fetching '{url}': {message}")]
    Network { url: String, message: String },

    #[error("negative-cached media failure (HTTP {http_status}, expires at {expires_at})")]
    NegativeCached { http_status: u16, expires_at: i64 },

    #[error("pinned media quota exceeded ({current_bytes} + {needed_bytes} > {max_bytes} bytes)")]
    PinnedQuotaExceeded {
        current_bytes: u64,
        needed_bytes: u64,
        max_bytes: u64,
    },

    #[error("remote screenshot skipped on metered connection")]
    MeteredSkipped,

    #[error("media request cancelled")]
    Cancelled,

    #[error("local icon not found for '{0}'")]
    NotFound(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite state error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("image codec error: {0}")]
    Image(#[from] image::ImageError),

    #[error("coalesced fetch failed: {0}")]
    CoalescedFailure(String),
}
