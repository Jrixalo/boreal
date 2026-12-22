// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP/2 coalesced fetcher, streaming 4 MiB download guard, priority semaphores,
//! safe image decoder & HiDPI WebP transcoder, local Fedora 45 icon resolver,
//! and Frame-1 `home_cache` precaching.

use crate::MediaError;
use crate::cache::{
    CachedMediaEntry, DecodedImage, DecodedImageCache, DiskCacheLookup, DiskMediaCache,
    DiskPutRequest, MediaCacheKey, MediaKind,
};
use boreal_core::model::HomeCardDto;
use boreal_core::paths::SWCATALOG_ICONS_DIRS;
use boreal_core::strip_desktop_suffix;
use bytes::Bytes;
use directories::BaseDirs;
use futures_util::StreamExt;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
use reqwest::Client;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use url::Url;

/// Canonical HTTP User-Agent for Boreal media fetches.
pub const BOREAL_USER_AGENT: &str = "Boreal/0.1 (Fedora)";
/// Maximum streaming HTTP download body size (`4 MiB`).
pub const MAX_DOWNLOAD_BYTES: usize = 4 * 1024 * 1024;
/// Maximum permitted source image width or height (`4096 px`).
pub const MAX_DECODE_DIMENSION: u32 = 4096;
/// Maximum permitted decoded RGBA pixel buffer size (`64 MiB`).
pub const MAX_DECODED_RGBA_BYTES: usize = 64 * 1024 * 1024;
/// Default concurrent remote icon download slots.
pub const DEFAULT_ICON_CONCURRENCY: usize = 4;
/// Default concurrent remote screenshot download slots.
pub const DEFAULT_SCREENSHOT_CONCURRENCY: usize = 2;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Strict HiDPI transcoding buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaBucket {
    /// 64×64 icon (1x scale).
    Icon1x,
    /// 128×128 icon (2x HiDPI scale).
    Icon2x,
    /// 480×270 screenshot thumbnail (1x scale).
    Screenshot1x,
    /// 960×540 screenshot thumbnail (2x HiDPI scale).
    Screenshot2x,
}

impl MediaBucket {
    /// Map `(kind, scale_factor)` onto one of the 4 canonical HiDPI buckets.
    pub fn for_request(kind: MediaKind, scale_factor: u32) -> Self {
        let hidpi = scale_factor >= 2;
        match (kind, hidpi) {
            (MediaKind::Icon, false) => Self::Icon1x,
            (MediaKind::Icon, true) => Self::Icon2x,
            (MediaKind::Screenshot | MediaKind::Banner, false) => Self::Screenshot1x,
            (MediaKind::Screenshot | MediaKind::Banner, true) => Self::Screenshot2x,
        }
    }

    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Icon1x => (64, 64),
            Self::Icon2x => (128, 128),
            Self::Screenshot1x => (480, 270),
            Self::Screenshot2x => (960, 540),
        }
    }

    pub fn scale_factor(self) -> u32 {
        match self {
            Self::Icon1x | Self::Screenshot1x => 1,
            Self::Icon2x | Self::Screenshot2x => 2,
        }
    }

    pub fn media_kind(self) -> MediaKind {
        match self {
            Self::Icon1x | Self::Icon2x => MediaKind::Icon,
            Self::Screenshot1x | Self::Screenshot2x => MediaKind::Screenshot,
        }
    }
}

/// Output of safe decode + HiDPI WebP transcode.
#[derive(Debug, Clone)]
pub struct TranscodedMedia {
    /// WebP-encoded thumbnail bytes ready for disk persistence.
    pub webp_bytes: Vec<u8>,
    /// Decoded RGBA8 buffer matching `width * height * 4` bytes.
    pub decoded: DecodedImage,
}

/// Validate image dimensions against Boreal's decompression-bomb limits
/// (`<= 4096×4096` and `<= 64 MiB` decoded RGBA).
pub fn validate_image_dimensions(width: u32, height: u32) -> Result<(), MediaError> {
    if width == 0 || height == 0 {
        return Err(MediaError::InvalidImage(
            "image has zero width or height".to_string(),
        ));
    }
    if width > MAX_DECODE_DIMENSION || height > MAX_DECODE_DIMENSION {
        return Err(MediaError::ImageDimensionsExceeded {
            width,
            height,
            max_dim: MAX_DECODE_DIMENSION,
        });
    }
    let rgba_bytes = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(4);
    if rgba_bytes > MAX_DECODED_RGBA_BYTES as u64 {
        return Err(MediaError::DecodedSizeExceeded {
            bytes: rgba_bytes,
            max_bytes: MAX_DECODED_RGBA_BYTES,
        });
    }
    Ok(())
}

/// Safely decode raw image bytes (PNG, JPEG, WebP) into tightly-packed RGBA8
/// while rejecting header dimensions `> 4096×4096` or decoded RGBA `> 64 MiB`
/// *before* allocating pixel buffers.
pub fn decode_rgba_safe(raw_bytes: &[u8]) -> Result<DecodedImage, MediaError> {
    let img = decode_dynamic_safe(raw_bytes)?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    DecodedImage::new(w, h, Bytes::from(rgba.into_raw()))
}

/// Safely decode raw image bytes, downscale into the strict HiDPI `bucket`
/// preserving aspect ratio (`Lanczos3`), and encode to WebP (`ImageFormat::WebP`).
pub fn decode_and_transcode(
    raw_bytes: &[u8],
    bucket: MediaBucket,
) -> Result<TranscodedMedia, MediaError> {
    let img = decode_dynamic_safe(raw_bytes)?;
    let (target_w, target_h) = bucket.dimensions();
    let resized = if img.width() > target_w || img.height() > target_h {
        img.resize(target_w, target_h, FilterType::Lanczos3)
    } else {
        img
    };

    let rgba = resized.to_rgba8();
    let (out_w, out_h) = rgba.dimensions();
    validate_image_dimensions(out_w, out_h)?;

    let mut webp_bytes = Vec::new();
    {
        let mut cursor = Cursor::new(&mut webp_bytes);
        image::DynamicImage::ImageRgba8(rgba.clone()).write_to(&mut cursor, ImageFormat::WebP)?;
    }

    let decoded = DecodedImage::new(out_w, out_h, Bytes::from(rgba.into_raw()))?;
    Ok(TranscodedMedia {
        webp_bytes,
        decoded,
    })
}

fn decode_dynamic_safe(raw_bytes: &[u8]) -> Result<image::DynamicImage, MediaError> {
    if raw_bytes.is_empty() {
        return Err(MediaError::InvalidImage("empty image payload".to_string()));
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODED_RGBA_BYTES as u64);

    // Phase 1: Inspect container header dimensions BEFORE allocating any pixel buffer.
    // `into_dimensions()` only reads header bytes (e.g. 24-byte PNG IHDR / JPEG SOF / WebP VP8)
    // so decompression bombs are rejected with exact dimensions and zero pixel allocation.
    let header_reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| MediaError::InvalidImage(e.to_string()))?;
    let format = header_reader.format().ok_or_else(|| {
        MediaError::UnsupportedFormat("unrecognized image container header".to_string())
    })?;
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP => {}
        other => {
            return Err(MediaError::UnsupportedFormat(format!("{other:?}")));
        }
    }
    let (width, height) = header_reader.into_dimensions()?;
    validate_image_dimensions(width, height)?;

    // Phase 2: Full bounded decode with hard dimension & memory allocation caps.
    let mut decoder = ImageReader::with_format(Cursor::new(raw_bytes), format);
    decoder.limits(limits);
    let img = decoder.decode().map_err(|err| match &err {
        image::ImageError::Limits(limit_err) => match limit_err.kind() {
            image::error::LimitErrorKind::DimensionError => MediaError::ImageDimensionsExceeded {
                width,
                height,
                max_dim: MAX_DECODE_DIMENSION,
            },
            image::error::LimitErrorKind::InsufficientMemory => MediaError::DecodedSizeExceeded {
                bytes: (width as u64)
                    .saturating_mul(height as u64)
                    .saturating_mul(4),
                max_bytes: MAX_DECODED_RGBA_BYTES,
            },
            _ => MediaError::Image(err),
        },
        _ => MediaError::Image(err),
    })?;
    validate_image_dimensions(img.width(), img.height())?;
    Ok(img)
}

// ============================================================================
// Local Fedora 45 AppStream, Flatpak (OSTree & OCI) & Hicolor Icon Resolver
// ============================================================================

/// Categorized local icon search root discovered on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconSearchRoot {
    /// AppStream/swcatalog or Flatpak appstream `icons/` tree containing `<size>/<name>.png`.
    AppStream { origin: String, icons_dir: PathBuf },
    /// Freedesktop `hicolor` theme directory containing `<size>/apps/<name>.{png,svg}`.
    HicolorTheme { theme_dir: PathBuf },
}

/// Resolves local application icons across Fedora 45 system and user paths:
/// - `/usr/share/swcatalog/icons`
/// - `/var/cache/swcatalog/icons`
/// - `/var/lib/flatpak/appstream/*/active/icons` & `<remote>/<arch>/active/icons`
/// - `/var/lib/flatpak/appstream/*/icons` & `<remote>/<arch>/icons` (Fedora OCI!)
/// - `~/.local/share/flatpak/appstream/` (both OSTree `active/icons` and OCI `icons`)
/// - Freedesktop `hicolor` icon theme dirs (user, flatpak exports, system)
#[derive(Debug, Clone)]
pub struct LocalIconResolver {
    roots: Vec<IconSearchRoot>,
}

impl LocalIconResolver {
    /// Discover all existing icon roots on the live Fedora system + current user home.
    pub fn system() -> Self {
        let base_dirs = BaseDirs::new();
        let user_data_dir = base_dirs
            .as_ref()
            .map(|b| b.data_local_dir().to_path_buf())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));

        let mut swcatalog_dirs: Vec<PathBuf> =
            SWCATALOG_ICONS_DIRS.iter().map(PathBuf::from).collect();
        swcatalog_dirs.push(PathBuf::from("/usr/share/app-info/icons"));

        let mut flatpak_appstream_dirs = vec![PathBuf::from("/var/lib/flatpak/appstream")];
        let mut hicolor_dirs = Vec::new();

        if let Some(ref data_dir) = user_data_dir {
            flatpak_appstream_dirs.push(data_dir.join("flatpak/appstream"));
            hicolor_dirs.push(data_dir.join("icons/hicolor"));
            hicolor_dirs.push(data_dir.join("flatpak/exports/share/icons/hicolor"));
        }
        hicolor_dirs.push(PathBuf::from(
            "/var/lib/flatpak/exports/share/icons/hicolor",
        ));
        hicolor_dirs.push(PathBuf::from("/usr/local/share/icons/hicolor"));
        hicolor_dirs.push(PathBuf::from("/usr/share/icons/hicolor"));

        Self::from_base_dirs(&swcatalog_dirs, &flatpak_appstream_dirs, &hicolor_dirs)
    }

    /// Build a resolver from explicit root directories (for isolated unit tests).
    pub fn from_base_dirs(
        swcatalog_icon_dirs: &[PathBuf],
        flatpak_appstream_dirs: &[PathBuf],
        hicolor_theme_dirs: &[PathBuf],
    ) -> Self {
        let mut roots = Vec::new();
        let mut seen = HashSet::new();

        // 1. swcatalog / app-info icons: `<base>/<origin>/<size>/<name>.png`
        for base in swcatalog_icon_dirs {
            if !base.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(base) else {
                continue;
            };
            let mut origins: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let path = e.path();
                    if path.is_dir() {
                        let name = e.file_name().to_str()?.to_string();
                        Some((name, path))
                    } else {
                        None
                    }
                })
                .collect();
            origins.sort_by(|a, b| a.0.cmp(&b.0));

            for (origin, dir) in origins {
                if seen.insert(dir.clone()) {
                    roots.push(IconSearchRoot::AppStream {
                        origin,
                        icons_dir: dir,
                    });
                }
            }
        }

        // 2. Flatpak appstream icons:
        //    - `<appstream>/<remote>/active/icons`
        //    - `<appstream>/<remote>/icons` (OCI)
        //    - `<appstream>/<remote>/<arch>/active/icons` (OSTree, e.g. Flathub)
        //    - `<appstream>/<remote>/<arch>/icons` (Fedora OCI!)
        for appstream_root in flatpak_appstream_dirs {
            if !appstream_root.is_dir() {
                continue;
            }
            let Ok(remotes) = fs::read_dir(appstream_root) else {
                continue;
            };
            let mut remote_dirs: Vec<(String, PathBuf)> = remotes
                .flatten()
                .filter_map(|e| {
                    let path = e.path();
                    if path.is_dir() {
                        Some((e.file_name().to_str()?.to_string(), path))
                    } else {
                        None
                    }
                })
                .collect();
            remote_dirs.sort_by(|a, b| a.0.cmp(&b.0));

            for (remote, remote_dir) in remote_dirs {
                let mut candidates =
                    vec![remote_dir.join("active/icons"), remote_dir.join("icons")];

                if let Ok(arch_entries) = fs::read_dir(&remote_dir) {
                    let mut arches: Vec<PathBuf> = arch_entries
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            let name = e.file_name();
                            let name_str = name.to_str()?;
                            if p.is_dir() && name_str != "active" && name_str != "icons" {
                                Some(p)
                            } else {
                                None
                            }
                        })
                        .collect();
                    arches.sort();
                    for arch_dir in arches {
                        candidates.push(arch_dir.join("active/icons"));
                        candidates.push(arch_dir.join("icons"));
                    }
                }

                for cand in candidates {
                    if cand.is_dir() && seen.insert(cand.clone()) {
                        roots.push(IconSearchRoot::AppStream {
                            origin: remote.clone(),
                            icons_dir: cand,
                        });
                    }
                }
            }
        }

        // 3. Hicolor icon theme directories.
        for hicolor in hicolor_theme_dirs {
            if hicolor.is_dir() && seen.insert(hicolor.clone()) {
                roots.push(IconSearchRoot::HicolorTheme {
                    theme_dir: hicolor.clone(),
                });
            }
        }

        Self { roots }
    }

    /// Return all discovered icon search roots in priority order.
    pub fn discovered_roots(&self) -> &[IconSearchRoot] {
        &self.roots
    }

    /// Resolve a local icon file by name/canonical ID or absolute path.
    ///
    /// - If `icon_name_or_path` is an existing absolute file path, returns it immediately.
    /// - If `origin_hint` is provided (e.g. `"flathub"` or `"fedora"`), matching
    ///   AppStream roots are searched first before falling back to other origins and `hicolor`.
    /// - `scale_factor >= 2` prioritizes `128x128` over `64x64`; `scale_factor <= 1`
    ///   prioritizes `64x64` then `128x128`.
    /// - Prefers raster formats (`.png`, `.webp`) over `.svg` when both exist.
    pub fn resolve(
        &self,
        icon_name_or_path: &str,
        origin_hint: Option<&str>,
        scale_factor: u32,
    ) -> Option<PathBuf> {
        let trimmed = icon_name_or_path.trim();
        if trimmed.is_empty() {
            return None;
        }

        // Direct existing path check.
        let as_path = Path::new(trimmed);
        if as_path.is_absolute() && as_path.is_file() {
            return Some(as_path.to_path_buf());
        }

        // Reject relative traversal in icon names.
        if trimmed.contains('/') || trimmed.contains("..") {
            return None;
        }

        let name_candidates = build_icon_name_candidates(trimmed);
        let prefer_hidpi = scale_factor >= 2;

        // Pass 1: AppStream roots matching origin_hint (if given).
        if let Some(hint) = origin_hint.map(str::trim).filter(|s| !s.is_empty()) {
            for root in &self.roots {
                if let IconSearchRoot::AppStream { origin, icons_dir } = root
                    && origin.eq_ignore_ascii_case(hint)
                    && let Some(found) =
                        search_appstream_dir(icons_dir, &name_candidates, prefer_hidpi)
                {
                    return Some(found);
                }
            }
        }

        // Pass 2: All remaining AppStream roots.
        for root in &self.roots {
            if let IconSearchRoot::AppStream { icons_dir, .. } = root
                && let Some(found) = search_appstream_dir(icons_dir, &name_candidates, prefer_hidpi)
            {
                return Some(found);
            }
        }

        // Pass 3: Hicolor theme roots (raster first, then scalable SVG).
        for root in &self.roots {
            if let IconSearchRoot::HicolorTheme { theme_dir } = root
                && let Some(found) = search_hicolor_dir(theme_dir, &name_candidates, prefer_hidpi)
            {
                return Some(found);
            }
        }

        None
    }

    /// Resolve strictly to a raster icon (`.png`, `.webp`, `.jpg`, `.jpeg`) that
    /// `decode_and_transcode` can safely transcode into a HiDPI WebP thumbnail.
    pub fn resolve_raster(
        &self,
        icon_name_or_path: &str,
        origin_hint: Option<&str>,
        scale_factor: u32,
    ) -> Option<PathBuf> {
        let path = self.resolve(icon_name_or_path, origin_hint, scale_factor)?;
        if is_raster_path(&path) {
            Some(path)
        } else {
            None
        }
    }
}

fn build_icon_name_candidates(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let stripped = strip_desktop_suffix(name);
    let stem = stripped
        .strip_suffix(".png")
        .or_else(|| stripped.strip_suffix(".webp"))
        .or_else(|| stripped.strip_suffix(".svg"))
        .unwrap_or(stripped);

    out.push(stem.to_string());
    if stripped != name {
        out.push(name.to_string());
    }
    out
}

fn search_appstream_dir(icons_dir: &Path, stems: &[String], prefer_hidpi: bool) -> Option<PathBuf> {
    let sizes: &[&str] = if prefer_hidpi {
        &["128x128", "128x128@2", "64x64@2", "64x64", "48x48"]
    } else {
        &["64x64", "128x128", "48x48", "64x64@2", "128x128@2"]
    };

    // Raster first across preferred sizes, then SVG fallback.
    for ext in ["png", "webp", "svg"] {
        for size in sizes {
            let size_dir = icons_dir.join(size);
            if !size_dir.is_dir() {
                continue;
            }
            for stem in stems {
                let candidate = size_dir.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn search_hicolor_dir(theme_dir: &Path, stems: &[String], prefer_hidpi: bool) -> Option<PathBuf> {
    let raster_sizes: &[&str] = if prefer_hidpi {
        &[
            "128x128",
            "128x128@2",
            "256x256",
            "64x64@2",
            "96x96",
            "192x192",
            "64x64",
            "512x512",
            "48x48",
        ]
    } else {
        &[
            "64x64",
            "128x128",
            "48x48",
            "64x64@2",
            "96x96",
            "256x256",
            "128x128@2",
        ]
    };

    for ext in ["png", "webp"] {
        for size in raster_sizes {
            let apps_dir = theme_dir.join(size).join("apps");
            if !apps_dir.is_dir() {
                continue;
            }
            for stem in stems {
                let candidate = apps_dir.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    // Scalable SVG fallback.
    let scalable_dir = theme_dir.join("scalable/apps");
    if scalable_dir.is_dir() {
        for stem in stems {
            let candidate = scalable_dir.join(format!("{stem}.svg"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_raster_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("webp")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
        })
}

// ============================================================================
// HTTP/2 Coalesced MediaPipeline
// ============================================================================

/// Broadcast state for coalesced in-flight downloads.
#[derive(Debug, Clone)]
pub enum FetchState {
    Pending,
    Ready(DecodedImage),
    Failed(Arc<MediaError>),
}

struct InFlightEntry {
    rx: watch::Receiver<FetchState>,
    waiters: Arc<AtomicUsize>,
    leader_cancel: CancellationToken,
}

/// RAII guard that decrements the active waiter count for a coalesced download and
/// cancels the leader HTTP request immediately if the last waiter drops/cancels.
struct WaiterGuard {
    waiters: Arc<AtomicUsize>,
    leader_cancel: CancellationToken,
    completed: bool,
}

impl WaiterGuard {
    fn new(waiters: Arc<AtomicUsize>, leader_cancel: CancellationToken) -> Self {
        waiters.fetch_add(1, Ordering::AcqRel);
        Self {
            waiters,
            leader_cancel,
            completed: false,
        }
    }

    fn mark_completed(&mut self) {
        self.completed = true;
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let remaining = self.waiters.fetch_sub(1, Ordering::AcqRel) - 1;
        if !self.completed && remaining == 0 {
            self.leader_cancel.cancel();
        }
    }
}

/// Configuration knobs for [`MediaPipeline`].
#[derive(Debug, Clone)]
pub struct MediaPipelineConfig {
    pub max_download_bytes: usize,
    pub icon_concurrency: usize,
    pub screenshot_concurrency: usize,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub initial_metered: bool,
}

impl Default for MediaPipelineConfig {
    fn default() -> Self {
        Self {
            max_download_bytes: MAX_DOWNLOAD_BYTES,
            icon_concurrency: DEFAULT_ICON_CONCURRENCY,
            screenshot_concurrency: DEFAULT_SCREENSHOT_CONCURRENCY,
            connect_timeout: CONNECT_TIMEOUT,
            request_timeout: REQUEST_TIMEOUT,
            initial_metered: false,
        }
    }
}

/// Summary returned by [`MediaPipeline::precache_home_icons`].
#[derive(Debug, Clone, Default)]
pub struct PrecacheReport {
    pub total: usize,
    pub already_cached: usize,
    pub newly_transcoded: usize,
    pub pinned: usize,
    pub failed: usize,
    /// Mapping of `canonical_id -> pre-transcoded local WebP path` for embedding
    /// into `catalog.db::home_cache` (`<150 ms` Frame-1 cold start).
    pub webp_paths: HashMap<String, PathBuf>,
}

/// End-to-end media pipeline combining:
/// - L1 32 MiB byte-accounted RGBA texture cache ([`DecodedImageCache`])
/// - L2 256 MiB bounded disk LRU cache ([`DiskMediaCache`])
/// - Local Fedora 45 icon resolver ([`LocalIconResolver`])
/// - Single HTTP/2 `reqwest::Client` (`connect_timeout=5s`, `timeout=15s`, zero cookies)
/// - 4 MiB streaming download cap (`bytes_stream()`)
/// - In-flight request coalescing (`HashMap<String, watch::Receiver<FetchState>>`)
/// - Priority semaphores (`4` icons / `2` screenshots) + `CancellationToken` + `metered` gate
pub struct MediaPipeline {
    client: Client,
    disk_cache: Arc<DiskMediaCache>,
    texture_cache: Arc<DecodedImageCache>,
    local_icons: Arc<LocalIconResolver>,
    icon_semaphore: Arc<Semaphore>,
    screenshot_semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<HashMap<String, InFlightEntry>>>,
    metered: Arc<AtomicBool>,
    max_download_bytes: usize,
}

impl MediaPipeline {
    /// Construct a new [`MediaPipeline`] using the provided caches and icon resolver.
    pub fn new(
        disk_cache: Arc<DiskMediaCache>,
        texture_cache: Arc<DecodedImageCache>,
        local_icons: Arc<LocalIconResolver>,
        config: MediaPipelineConfig,
    ) -> Result<Self, MediaError> {
        let client = Client::builder()
            .user_agent(BOREAL_USER_AGENT)
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .http2_adaptive_window(true)
            .build()
            .map_err(|e| MediaError::Network {
                url: "<client-init>".to_string(),
                message: e.to_string(),
            })?;

        Ok(Self {
            client,
            disk_cache,
            texture_cache,
            local_icons,
            icon_semaphore: Arc::new(Semaphore::new(config.icon_concurrency.max(1))),
            screenshot_semaphore: Arc::new(Semaphore::new(config.screenshot_concurrency.max(1))),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            metered: Arc::new(AtomicBool::new(config.initial_metered)),
            max_download_bytes: config.max_download_bytes,
        })
    }

    /// Access the underlying bounded disk cache.
    pub fn disk_cache(&self) -> &Arc<DiskMediaCache> {
        &self.disk_cache
    }

    /// Access the underlying 32 MiB byte-accounted RGBA texture cache.
    pub fn texture_cache(&self) -> &Arc<DecodedImageCache> {
        &self.texture_cache
    }

    /// Access the local Fedora 45 icon resolver.
    pub fn local_icons(&self) -> &Arc<LocalIconResolver> {
        &self.local_icons
    }

    /// Toggle metered-network mode (`NetworkManager::Metered`).
    /// When `true`, uncached remote screenshots are skipped while icons and
    /// already-cached assets continue to be served normally.
    pub fn set_metered(&self, metered: bool) {
        self.metered.store(metered, Ordering::Release);
    }

    /// Returns `true` when metered mode is active.
    pub fn is_metered(&self) -> bool {
        self.metered.load(Ordering::Acquire)
    }

    /// Fetch (or retrieve from L1/L2 cache) a remote icon or screenshot,
    /// coalescing concurrent identical requests and honouring priority semaphores,
    /// cancellation tokens, 4 MiB streaming caps, negative caching, and metered policy.
    pub async fn fetch_remote(
        &self,
        url: &str,
        kind: MediaKind,
        scale_factor: u32,
        app_id_hint: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<DecodedImage, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        validate_remote_url(url)?;

        let bucket = MediaBucket::for_request(kind, scale_factor);
        let (bw, bh) = bucket.dimensions();
        let key = MediaCacheKey::new(url, bw, bh, bucket.scale_factor(), kind);

        // L1: RAM byte-accounted RGBA cache.
        if let Some(hit) = self.texture_cache.get(kind, &key) {
            return Ok(hit);
        }

        // L2: Disk LRU cache (includes active 6h negative-cache hits).
        if let Some(hit) = self.check_disk_cache(kind, &key).await? {
            return Ok(hit);
        }

        // Metered connection gate: skip uncached remote screenshots/banners,
        // while allowing icons and already-cached assets above.
        if self.is_metered() && kind != MediaKind::Icon {
            return Err(MediaError::MeteredSkipped);
        }

        // Coalesce concurrent requests for the same cache key.
        let (mut rx, leader_tx, mut waiter_guard, leader_cancel) =
            self.join_or_start_coalesced(&key);

        if let Some(tx) = leader_tx {
            // We are the coalesced leader: spawn the actual fetch onto Tokio so even
            // if one caller cancels while another waiter remains, the leader keeps running
            // until either it completes or the last waiter drops (`leader_cancel`).
            let pipeline_client = self.client.clone();
            let disk_cache = Arc::clone(&self.disk_cache);
            let texture_cache = Arc::clone(&self.texture_cache);
            let in_flight = Arc::clone(&self.in_flight);
            let semaphore = match kind {
                MediaKind::Icon => Arc::clone(&self.icon_semaphore),
                MediaKind::Screenshot | MediaKind::Banner => Arc::clone(&self.screenshot_semaphore),
            };
            let max_download_bytes = self.max_download_bytes;
            let url_owned = url.to_string();
            let app_hint_owned = app_id_hint.map(ToString::to_string);
            let key_owned = key.clone();
            let leader_cancel_task = leader_cancel.clone();

            tokio::spawn(async move {
                let outcome = execute_remote_fetch(
                    &pipeline_client,
                    &disk_cache,
                    &texture_cache,
                    &semaphore,
                    &key_owned,
                    &url_owned,
                    app_hint_owned.as_deref(),
                    kind,
                    bucket,
                    max_download_bytes,
                    leader_cancel_task,
                )
                .await;

                // Remove from in-flight map BEFORE broadcasting final state so any
                // brand-new caller either observes L1/L2 cache or starts cleanly.
                {
                    let mut map = in_flight.lock().expect("in-flight map mutex poisoned");
                    map.remove(key_owned.as_str());
                }

                let final_state = match outcome {
                    Ok(decoded) => FetchState::Ready(decoded),
                    Err(err) => FetchState::Failed(Arc::new(err)),
                };
                let _ = tx.send(final_state);
            });
        }

        // Wait on the coalesced `watch::Receiver<FetchState>` while honouring this
        // specific caller's `CancellationToken` immediately.
        let result = loop {
            {
                let current = rx.borrow();
                match &*current {
                    FetchState::Pending => {}
                    FetchState::Ready(img) => break Ok(img.clone()),
                    FetchState::Failed(err) => break Err(clone_media_error(err)),
                }
            }

            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    break Err(MediaError::Cancelled);
                }
                changed = rx.changed() => {
                    if changed.is_err() {
                        break Err(MediaError::Cancelled);
                    }
                }
            }
        };

        if result.is_ok() {
            waiter_guard.mark_completed();
        }
        result
    }

    /// Resolve a local raster icon (from explicit path or [`LocalIconResolver`]),
    /// transcode to HiDPI WebP in [`DiskMediaCache`], populate L1 [`DecodedImageCache`],
    /// and return both the cached entry and decoded RGBA image.
    pub async fn load_local_icon(
        &self,
        icon_name_or_path: &str,
        origin_hint: Option<&str>,
        scale_factor: u32,
        app_id_hint: Option<&str>,
        pin: bool,
    ) -> Result<(CachedMediaEntry, DecodedImage), MediaError> {
        let resolved_path = self
            .local_icons
            .resolve_raster(icon_name_or_path, origin_hint, scale_factor)
            .ok_or_else(|| MediaError::NotFound(icon_name_or_path.to_string()))?;

        let source_uri = format!("local://{}", resolved_path.display());
        let bucket = MediaBucket::for_request(MediaKind::Icon, scale_factor);
        let (bw, bh) = bucket.dimensions();
        let key = MediaCacheKey::new(&source_uri, bw, bh, bucket.scale_factor(), MediaKind::Icon);

        // Check disk cache first (also honouring L1 if already decoded).
        if let DiskCacheLookup::Hit(entry) = self.disk_cache.get(&key)? {
            let entry = *entry;
            if pin && entry.pin_count == 0 {
                let _ = self.disk_cache.try_pin(&key)?;
            }
            if let Some(ram) = self.texture_cache.get(MediaKind::Icon, &key) {
                return Ok((entry, ram));
            }
            let path = entry.abs_path.clone();
            let decoded =
                tokio::task::spawn_blocking(move || -> Result<DecodedImage, MediaError> {
                    let bytes = fs::read(&path)?;
                    decode_rgba_safe(&bytes)
                })
                .await
                .map_err(|e| MediaError::InvalidImage(format!("decode task panicked: {e}")))??;

            self.texture_cache
                .insert(MediaKind::Icon, key.clone(), decoded.clone());
            return Ok((entry, decoded));
        }

        // Transcode local icon on blocking pool.
        let path_for_read = resolved_path.clone();
        let transcoded =
            tokio::task::spawn_blocking(move || -> Result<TranscodedMedia, MediaError> {
                let raw = fs::read(&path_for_read)?;
                decode_and_transcode(&raw, bucket)
            })
            .await
            .map_err(|e| MediaError::InvalidImage(format!("transcode task panicked: {e}")))??;

        let entry = self.disk_cache.put(&DiskPutRequest {
            key: &key,
            url: &source_uri,
            app_id_hint,
            media_kind: MediaKind::Icon,
            mime_type: "image/webp",
            width: transcoded.decoded.width,
            height: transcoded.decoded.height,
            scale_factor: bucket.scale_factor(),
            etag: None,
            bytes: &transcoded.webp_bytes,
            pinned: false,
        })?;

        if pin {
            let _ = self.disk_cache.try_pin(&key)?;
        }

        self.texture_cache
            .insert(MediaKind::Icon, key, transcoded.decoded.clone());
        Ok((entry, transcoded.decoded))
    }

    /// Resolve and fetch an app icon using Boreal's full fallback chain:
    /// 1. Explicit `icon_local_path` (if provided)
    /// 2. [`LocalIconResolver`] lookup by `canonical_id` + `origin_hint`
    /// 3. Remote `icon_remote_url` via HTTP/2 coalesced pipeline
    pub async fn fetch_app_icon(
        &self,
        canonical_id: &str,
        origin_hint: Option<&str>,
        icon_local_path: Option<&str>,
        icon_remote_url: Option<&str>,
        scale_factor: u32,
        cancel: CancellationToken,
    ) -> Result<DecodedImage, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        if let Some(local_path) = icon_local_path.filter(|s| !s.trim().is_empty())
            && let Ok((_, img)) = self
                .load_local_icon(
                    local_path,
                    origin_hint,
                    scale_factor,
                    Some(canonical_id),
                    false,
                )
                .await
        {
            return Ok(img);
        }

        if let Ok((_, img)) = self
            .load_local_icon(
                canonical_id,
                origin_hint,
                scale_factor,
                Some(canonical_id),
                false,
            )
            .await
        {
            return Ok(img);
        }

        if let Some(remote_url) = icon_remote_url.filter(|s| !s.trim().is_empty()) {
            return self
                .fetch_remote(
                    remote_url,
                    MediaKind::Icon,
                    scale_factor,
                    Some(canonical_id),
                    cancel,
                )
                .await;
        }

        Err(MediaError::NotFound(canonical_id.to_string()))
    }

    /// Pre-transcode and pin Frame-1 `home_cache` Explore icons into `$XDG_CACHE_HOME/boreal/media/`
    /// during `boreal-sync`, enabling `<150 ms` cold start without spawning image decoders on Frame-1.
    ///
    /// Respects [`DiskCacheConfig::max_pinned_bytes`] (`<= 32 MiB`) via soft pinning
    /// (`try_pin`) so overflowing the pin cap never aborts the batch.
    pub async fn precache_home_icons(
        &self,
        cards: &[HomeCardDto],
        scale_factor: u32,
        cancel: CancellationToken,
    ) -> PrecacheReport {
        let mut report = PrecacheReport {
            total: cards.len(),
            ..Default::default()
        };

        let bucket = MediaBucket::for_request(MediaKind::Icon, scale_factor);
        let (bw, bh) = bucket.dimensions();

        for card in cards {
            if cancel.is_cancelled() {
                break;
            }

            // 1. Try local raster icon (explicit path first, then LocalIconResolver).
            let local_candidate = card
                .icon_local_path
                .as_deref()
                .and_then(|p| {
                    self.local_icons
                        .resolve_raster(p, Some(&card.primary_source), scale_factor)
                })
                .or_else(|| {
                    self.local_icons.resolve_raster(
                        &card.canonical_id,
                        Some(&card.primary_source),
                        scale_factor,
                    )
                });

            if let Some(local_path) = local_candidate {
                let source_uri = format!("local://{}", local_path.display());
                let key =
                    MediaCacheKey::new(&source_uri, bw, bh, bucket.scale_factor(), MediaKind::Icon);
                let was_cached = matches!(self.disk_cache.get(&key), Ok(DiskCacheLookup::Hit(_)));

                match self
                    .load_local_icon(
                        &local_path.to_string_lossy(),
                        Some(&card.primary_source),
                        scale_factor,
                        Some(&card.canonical_id),
                        true,
                    )
                    .await
                {
                    Ok((entry, _)) => {
                        if was_cached {
                            report.already_cached += 1;
                        } else {
                            report.newly_transcoded += 1;
                        }
                        if matches!(
                            self.disk_cache.get(&entry.cache_key),
                            Ok(DiskCacheLookup::Hit(ref e)) if e.pin_count > 0
                        ) {
                            report.pinned += 1;
                        }
                        report
                            .webp_paths
                            .insert(card.canonical_id.clone(), entry.abs_path);
                        continue;
                    }
                    Err(err) => {
                        warn!(
                            app = %card.canonical_id,
                            error = %err,
                            "local home icon precache failed; checking remote fallback"
                        );
                    }
                }
            }

            // 2. Remote icon fallback.
            if let Some(remote_url) = card
                .icon_remote_url
                .as_deref()
                .filter(|u| !u.trim().is_empty())
            {
                let key =
                    MediaCacheKey::new(remote_url, bw, bh, bucket.scale_factor(), MediaKind::Icon);
                let was_cached = matches!(self.disk_cache.get(&key), Ok(DiskCacheLookup::Hit(_)));

                match self
                    .fetch_remote(
                        remote_url,
                        MediaKind::Icon,
                        scale_factor,
                        Some(&card.canonical_id),
                        cancel.clone(),
                    )
                    .await
                {
                    Ok(_) => {
                        if was_cached {
                            report.already_cached += 1;
                        } else {
                            report.newly_transcoded += 1;
                        }
                        if let Ok(true) = self.disk_cache.try_pin(&key) {
                            report.pinned += 1;
                        }
                        if let Ok(DiskCacheLookup::Hit(entry)) = self.disk_cache.get(&key) {
                            report
                                .webp_paths
                                .insert(card.canonical_id.clone(), entry.abs_path);
                        }
                        continue;
                    }
                    Err(err) => {
                        debug!(
                            app = %card.canonical_id,
                            url = remote_url,
                            error = %err,
                            "remote home icon precache failed"
                        );
                    }
                }
            }

            report.failed += 1;
        }

        report
    }

    async fn check_disk_cache(
        &self,
        kind: MediaKind,
        key: &MediaCacheKey,
    ) -> Result<Option<DecodedImage>, MediaError> {
        match self.disk_cache.get(key)? {
            DiskCacheLookup::Hit(entry) => {
                let path = entry.abs_path;
                let decoded =
                    tokio::task::spawn_blocking(move || -> Result<DecodedImage, MediaError> {
                        let bytes = fs::read(&path)?;
                        decode_rgba_safe(&bytes)
                    })
                    .await
                    .map_err(|e| {
                        MediaError::InvalidImage(format!("decode task panicked: {e}"))
                    })??;
                self.texture_cache
                    .insert(kind, key.clone(), decoded.clone());
                Ok(Some(decoded))
            }
            DiskCacheLookup::NegativeHit {
                http_status,
                expires_at,
            } => Err(MediaError::NegativeCached {
                http_status,
                expires_at,
            }),
            DiskCacheLookup::Miss => Ok(None),
        }
    }

    fn join_or_start_coalesced(
        &self,
        key: &MediaCacheKey,
    ) -> (
        watch::Receiver<FetchState>,
        Option<watch::Sender<FetchState>>,
        WaiterGuard,
        CancellationToken,
    ) {
        let mut map = self.in_flight.lock().expect("in-flight map mutex poisoned");
        if let Some(existing) = map.get(key.as_str()) {
            let guard = WaiterGuard::new(
                Arc::clone(&existing.waiters),
                existing.leader_cancel.clone(),
            );
            return (
                existing.rx.clone(),
                None,
                guard,
                existing.leader_cancel.clone(),
            );
        }

        let (tx, rx) = watch::channel(FetchState::Pending);
        let waiters = Arc::new(AtomicUsize::new(0));
        let leader_cancel = CancellationToken::new();
        let guard = WaiterGuard::new(Arc::clone(&waiters), leader_cancel.clone());
        map.insert(
            key.as_str().to_string(),
            InFlightEntry {
                rx: rx.clone(),
                waiters,
                leader_cancel: leader_cancel.clone(),
            },
        );
        (rx, Some(tx), guard, leader_cancel)
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_remote_fetch(
    client: &Client,
    disk_cache: &Arc<DiskMediaCache>,
    texture_cache: &Arc<DecodedImageCache>,
    semaphore: &Arc<Semaphore>,
    key: &MediaCacheKey,
    url: &str,
    app_id_hint: Option<&str>,
    kind: MediaKind,
    bucket: MediaBucket,
    max_download_bytes: usize,
    cancel: CancellationToken,
) -> Result<DecodedImage, MediaError> {
    // 1. Acquire priority slot (4 icon / 2 screenshot), cancelling immediately if off-screen.
    let _permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(MediaError::Cancelled),
        permit = semaphore.clone().acquire_owned() => {
            permit.map_err(|_| MediaError::Cancelled)?
        }
    };

    // 2. Send HTTP/2 request (cancellable).
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(MediaError::Cancelled),
        resp = client.get(url).send() => {
            resp.map_err(|e| MediaError::Network {
                url: url.to_string(),
                message: e.to_string(),
            })?
        }
    };

    let status = response.status();
    if status.as_u16() == 404 || status.as_u16() == 410 {
        let _ = disk_cache.put_negative(key, url, kind, app_id_hint, status.as_u16());
        return Err(MediaError::HttpStatus {
            url: url.to_string(),
            status: status.as_u16(),
        });
    }
    if !status.is_success() {
        return Err(MediaError::HttpStatus {
            url: url.to_string(),
            status: status.as_u16(),
        });
    }

    // Reject captive-portal HTML responses before buffering or poisoning cache.
    if let Some(ct) = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        let media_type = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if media_type.starts_with("text/") || media_type == "application/xhtml+xml" {
            return Err(MediaError::InvalidContentType {
                url: url.to_string(),
                content_type: media_type,
            });
        }
    }

    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);

    // 3. Enforce 4 MiB streaming download cap BEFORE buffering.
    if let Some(content_len) = response.content_length()
        && content_len > max_download_bytes as u64
    {
        return Err(MediaError::DownloadTooLarge {
            max_bytes: max_download_bytes,
            observed_bytes: content_len,
        });
    }

    let initial_cap = response
        .content_length()
        .map(|l| (l as usize).min(max_download_bytes))
        .unwrap_or(16 * 1024);
    let mut raw_bytes = Vec::with_capacity(initial_cap);
    let mut stream = response.bytes_stream();

    while let Some(chunk_res) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(MediaError::Cancelled),
        next = stream.next() => next,
    } {
        let chunk = chunk_res.map_err(|e| MediaError::Network {
            url: url.to_string(),
            message: e.to_string(),
        })?;
        let new_len = raw_bytes.len().saturating_add(chunk.len());
        if new_len > max_download_bytes {
            return Err(MediaError::DownloadTooLarge {
                max_bytes: max_download_bytes,
                observed_bytes: new_len as u64,
            });
        }
        raw_bytes.extend_from_slice(&chunk);
    }

    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }

    // 4. Safe decode + HiDPI WebP transcode on blocking worker thread.
    let transcoded = tokio::task::spawn_blocking(move || decode_and_transcode(&raw_bytes, bucket))
        .await
        .map_err(|e| MediaError::InvalidImage(format!("transcode task panicked: {e}")))??;

    // 5. Persist to bounded 256 MiB disk LRU + populate 32 MiB RAM texture cache.
    disk_cache.put(&DiskPutRequest {
        key,
        url,
        app_id_hint,
        media_kind: kind,
        mime_type: "image/webp",
        width: transcoded.decoded.width,
        height: transcoded.decoded.height,
        scale_factor: bucket.scale_factor(),
        etag: etag.as_deref(),
        bytes: &transcoded.webp_bytes,
        pinned: false,
    })?;

    texture_cache.insert(kind, key.clone(), transcoded.decoded.clone());
    Ok(transcoded.decoded)
}

fn validate_remote_url(raw: &str) -> Result<Url, MediaError> {
    let parsed = Url::parse(raw).map_err(|e| MediaError::InvalidUrl {
        url: raw.to_string(),
        reason: e.to_string(),
    })?;
    match parsed.scheme() {
        "https" | "http" => Ok(parsed),
        scheme => Err(MediaError::InvalidUrl {
            url: raw.to_string(),
            reason: format!("unsupported URL scheme '{scheme}'"),
        }),
    }
}

fn clone_media_error(err: &MediaError) -> MediaError {
    match err {
        MediaError::InvalidCacheKey(s) => MediaError::InvalidCacheKey(s.clone()),
        MediaError::InvalidUrl { url, reason } => MediaError::InvalidUrl {
            url: url.clone(),
            reason: reason.clone(),
        },
        MediaError::InvalidContentType { url, content_type } => MediaError::InvalidContentType {
            url: url.clone(),
            content_type: content_type.clone(),
        },
        MediaError::DownloadTooLarge {
            max_bytes,
            observed_bytes,
        } => MediaError::DownloadTooLarge {
            max_bytes: *max_bytes,
            observed_bytes: *observed_bytes,
        },
        MediaError::ImageDimensionsExceeded {
            width,
            height,
            max_dim,
        } => MediaError::ImageDimensionsExceeded {
            width: *width,
            height: *height,
            max_dim: *max_dim,
        },
        MediaError::DecodedSizeExceeded { bytes, max_bytes } => MediaError::DecodedSizeExceeded {
            bytes: *bytes,
            max_bytes: *max_bytes,
        },
        MediaError::InvalidImage(s) => MediaError::InvalidImage(s.clone()),
        MediaError::UnsupportedFormat(s) => MediaError::UnsupportedFormat(s.clone()),
        MediaError::HttpStatus { url, status } => MediaError::HttpStatus {
            url: url.clone(),
            status: *status,
        },
        MediaError::Network { url, message } => MediaError::Network {
            url: url.clone(),
            message: message.clone(),
        },
        MediaError::NegativeCached {
            http_status,
            expires_at,
        } => MediaError::NegativeCached {
            http_status: *http_status,
            expires_at: *expires_at,
        },
        MediaError::PinnedQuotaExceeded {
            current_bytes,
            needed_bytes,
            max_bytes,
        } => MediaError::PinnedQuotaExceeded {
            current_bytes: *current_bytes,
            needed_bytes: *needed_bytes,
            max_bytes: *max_bytes,
        },
        MediaError::MeteredSkipped => MediaError::MeteredSkipped,
        MediaError::Cancelled => MediaError::Cancelled,
        MediaError::NotFound(s) => MediaError::NotFound(s.clone()),
        MediaError::CoalescedFailure(s) => MediaError::CoalescedFailure(s.clone()),
        MediaError::Io(_) | MediaError::Sqlite(_) | MediaError::Image(_) => {
            MediaError::CoalescedFailure(err.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::DiskCacheConfig;
    use boreal_core::model::{AppKind, TrustTier};
    use image::{ImageBuffer, Rgba};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_png_bytes(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let img = ImageBuffer::from_pixel(width, height, Rgba(color));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    /// Craft a minimal PNG whose IHDR header claims `width x height` (e.g. 5000x5000)
    /// while occupying < 80 bytes on disk, exercising header-level bomb rejection.
    fn make_png_dimension_bomb(width: u32, height: u32) -> Vec<u8> {
        let mut png = make_png_bytes(1, 1, [255, 0, 0, 255]);
        // PNG signature (8 bytes) + IHDR length (4) + "IHDR" (4) => width at [16..20], height at [20..24].
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        // Recompute CRC32 for IHDR chunk [12..29] so PNG header parser accepts it cleanly.
        let crc = crc32_ieee(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= b as u32;
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xedb8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn test_pipeline(tmp: &Path, config: MediaPipelineConfig) -> MediaPipeline {
        let disk = Arc::new(
            DiskMediaCache::open(DiskCacheConfig::with_limits(
                tmp.join("media"),
                tmp.join("state.db"),
                32 * 1024 * 1024,
                24 * 1024 * 1024,
                4 * 1024 * 1024,
            ))
            .unwrap(),
        );
        let tex = Arc::new(DecodedImageCache::new());
        let local = Arc::new(LocalIconResolver::from_base_dirs(&[], &[], &[]));
        MediaPipeline::new(disk, tex, local, config).unwrap()
    }

    async fn spawn_mock_http_server(
        handler: impl Fn(String) -> (u16, &'static str, Vec<u8>, bool) + Send + Sync + 'static,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let hits_req = Arc::clone(&hits_bg);
                let handler_req = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 2048];
                    let n = socket.read(&mut req_buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req_str = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req_str
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    hits_req.fetch_add(1, Ordering::SeqCst);

                    let (status, content_type, body, send_content_length) = handler_req(path);
                    let status_text = match status {
                        200 => "OK",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let header = if send_content_length {
                        format!(
                            "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                    } else {
                        format!(
                            "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n"
                        )
                    };
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), hits)
    }

    #[test]
    fn dimension_bomb_and_invalid_sizes_rejected_before_allocation() {
        assert!(validate_image_dimensions(4096, 4096).is_ok());
        assert!(matches!(
            validate_image_dimensions(0, 128),
            Err(MediaError::InvalidImage(_))
        ));
        assert!(matches!(
            validate_image_dimensions(4097, 64),
            Err(MediaError::ImageDimensionsExceeded {
                width: 4097,
                height: 64,
                ..
            })
        ));

        let bomb = make_png_dimension_bomb(8192, 8192);
        assert!(bomb.len() < 200);
        let err = decode_and_transcode(&bomb, MediaBucket::Icon2x).unwrap_err();
        assert!(
            matches!(
                err,
                MediaError::ImageDimensionsExceeded {
                    width: 8192,
                    height: 8192,
                    ..
                }
            ),
            "expected ImageDimensionsExceeded, got: {err:?}"
        );
    }

    #[test]
    fn webp_thumbnail_transcoding_round_trip_all_buckets() {
        // 512x512 icon -> Icon1x (64x64) and Icon2x (128x128).
        let src_icon = make_png_bytes(512, 512, [40, 120, 220, 255]);
        for (bucket, exp_w, exp_h) in [
            (MediaBucket::Icon1x, 64, 64),
            (MediaBucket::Icon2x, 128, 128),
        ] {
            let out = decode_and_transcode(&src_icon, bucket).unwrap();
            assert_eq!(&out.webp_bytes[..4], b"RIFF");
            assert_eq!(&out.webp_bytes[8..12], b"WEBP");
            assert_eq!(out.decoded.width, exp_w);
            assert_eq!(out.decoded.height, exp_h);
            assert_eq!(out.decoded.byte_size(), (exp_w * exp_h * 4) as usize);

            // Round-trip decode from WebP bytes verifies lossless fidelity & exact dimensions.
            let roundtrip = decode_rgba_safe(&out.webp_bytes).unwrap();
            assert_eq!(roundtrip.width, exp_w);
            assert_eq!(roundtrip.height, exp_h);
            assert_eq!(roundtrip.rgba, out.decoded.rgba);
        }

        // 1920x1080 screenshot -> Screenshot1x (480x270) and Screenshot2x (960x540).
        let src_shot = make_png_bytes(1920, 1080, [15, 200, 90, 255]);
        for (bucket, exp_w, exp_h) in [
            (MediaBucket::Screenshot1x, 480, 270),
            (MediaBucket::Screenshot2x, 960, 540),
        ] {
            let out = decode_and_transcode(&src_shot, bucket).unwrap();
            assert_eq!(&out.webp_bytes[..4], b"RIFF");
            assert_eq!(&out.webp_bytes[8..12], b"WEBP");
            assert_eq!(out.decoded.width, exp_w);
            assert_eq!(out.decoded.height, exp_h);

            let roundtrip = decode_rgba_safe(&out.webp_bytes).unwrap();
            assert_eq!(roundtrip.width, exp_w);
            assert_eq!(roundtrip.height, exp_h);
        }
    }

    #[test]
    fn local_icon_resolver_handles_all_layouts_including_fedora_oci() {
        let tmp = TempDir::new().unwrap();
        let sw = tmp.path().join("swcatalog/icons");
        let fp = tmp.path().join("flatpak/appstream");
        let hi = tmp.path().join("icons/hicolor");

        let png = make_png_bytes(128, 128, [10, 20, 30, 255]);

        // swcatalog layout
        fs::create_dir_all(sw.join("fedora/128x128")).unwrap();
        fs::write(sw.join("fedora/128x128/org.example.SwApp.png"), &png).unwrap();

        // Flathub OSTree layout (<remote>/<arch>/active/icons/<size>)
        fs::create_dir_all(fp.join("flathub/x86_64/active/icons/128x128")).unwrap();
        fs::write(
            fp.join("flathub/x86_64/active/icons/128x128/org.example.FlathubApp.png"),
            &png,
        )
        .unwrap();

        // Fedora OCI Flatpak layout (<remote>/<arch>/icons/<size>, NO `active/` dir!)
        fs::create_dir_all(fp.join("fedora/x86_64/icons/64x64")).unwrap();
        fs::create_dir_all(fp.join("fedora/x86_64/icons/128x128")).unwrap();
        fs::write(
            fp.join("fedora/x86_64/icons/64x64/org.example.OciApp.png"),
            &png,
        )
        .unwrap();
        fs::write(
            fp.join("fedora/x86_64/icons/128x128/org.example.OciApp.png"),
            &png,
        )
        .unwrap();

        // Hicolor layout
        fs::create_dir_all(hi.join("128x128/apps")).unwrap();
        fs::write(hi.join("128x128/apps/org.example.HicolorApp.png"), &png).unwrap();

        let resolver = LocalIconResolver::from_base_dirs(&[sw], &[fp], &[hi]);

        assert!(
            resolver
                .resolve("org.example.SwApp.desktop", Some("fedora"), 2)
                .unwrap()
                .ends_with("fedora/128x128/org.example.SwApp.png")
        );
        assert!(
            resolver
                .resolve("org.example.FlathubApp", Some("flathub"), 2)
                .unwrap()
                .ends_with("flathub/x86_64/active/icons/128x128/org.example.FlathubApp.png")
        );
        assert!(
            resolver
                .resolve("org.example.OciApp", Some("fedora"), 2)
                .unwrap()
                .ends_with("fedora/x86_64/icons/128x128/org.example.OciApp.png")
        );
        assert!(
            resolver
                .resolve("org.example.OciApp", Some("fedora"), 1)
                .unwrap()
                .ends_with("fedora/x86_64/icons/64x64/org.example.OciApp.png")
        );
        assert!(
            resolver
                .resolve("org.example.HicolorApp", None, 2)
                .unwrap()
                .ends_with("128x128/apps/org.example.HicolorApp.png")
        );
        assert!(resolver.resolve("../etc/passwd", None, 1).is_none());
    }

    #[test]
    fn live_fedora_45_local_icon_resolution_swcatalog_and_flatpak() {
        let resolver = LocalIconResolver::system();
        assert!(
            !resolver.discovered_roots().is_empty(),
            "expected at least one live Fedora icon root"
        );

        // Helper to pick the first real `.png` icon stem from a directory if it exists.
        let first_png_stem = |dir: &Path| -> Option<String> {
            fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("png") {
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                } else {
                    None
                }
            })
        };

        // 1. Live `/usr/share/swcatalog/icons/fedora/128x128`
        let sw_fedora = Path::new("/usr/share/swcatalog/icons/fedora/128x128");
        if let Some(stem) = first_png_stem(sw_fedora) {
            let resolved = resolver
                .resolve_raster(&stem, Some("fedora"), 2)
                .unwrap_or_else(|| panic!("failed to resolve live swcatalog icon '{stem}'"));
            assert!(resolved.is_file());
            let raw = fs::read(&resolved).unwrap();
            let transcoded = decode_and_transcode(&raw, MediaBucket::Icon2x).unwrap();
            assert!(transcoded.decoded.width <= 128 && transcoded.decoded.height <= 128);
        }

        // 2. Live `/var/lib/flatpak/appstream/flathub/x86_64/active/icons/128x128` (OSTree)
        let fp_flathub =
            Path::new("/var/lib/flatpak/appstream/flathub/x86_64/active/icons/128x128");
        if let Some(stem) = first_png_stem(fp_flathub) {
            let resolved = resolver
                .resolve_raster(&stem, Some("flathub"), 2)
                .unwrap_or_else(|| panic!("failed to resolve live Flathub icon '{stem}'"));
            assert!(resolved.is_file());
        }

        // 3. Live `/var/lib/flatpak/appstream/fedora/x86_64/icons/128x128` (Fedora OCI!)
        let fp_fedora_oci = Path::new("/var/lib/flatpak/appstream/fedora/x86_64/icons/128x128");
        if let Some(stem) = first_png_stem(fp_fedora_oci) {
            let resolved = resolver
                .resolve_raster(&stem, Some("fedora"), 2)
                .unwrap_or_else(|| panic!("failed to resolve live Fedora OCI icon '{stem}'"));
            assert!(resolved.is_file());
        }
    }

    #[tokio::test]
    async fn streaming_download_cap_rejects_oversized_bodies() {
        let tmp = TempDir::new().unwrap();
        // Use a tight 32 KiB download cap to exercise both Content-Length and streaming rejection fast.
        let pipeline = test_pipeline(
            tmp.path(),
            MediaPipelineConfig {
                max_download_bytes: 32 * 1024,
                ..Default::default()
            },
        );

        let (base_url, _hits) = spawn_mock_http_server(|path| {
            let big = vec![0xABu8; 64 * 1024];
            if path == "/with-cl" {
                (200, "image/png", big, true)
            } else {
                (200, "image/png", big, false)
            }
        })
        .await;

        let err1 = pipeline
            .fetch_remote(
                &format!("{base_url}/with-cl"),
                MediaKind::Icon,
                2,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err1,
                MediaError::DownloadTooLarge {
                    max_bytes: 32768,
                    ..
                }
            ),
            "expected DownloadTooLarge (Content-Length), got: {err1:?}"
        );

        let err2 = pipeline
            .fetch_remote(
                &format!("{base_url}/no-cl"),
                MediaKind::Icon,
                2,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err2,
                MediaError::DownloadTooLarge {
                    max_bytes: 32768,
                    ..
                }
            ),
            "expected DownloadTooLarge (streaming), got: {err2:?}"
        );
    }

    #[tokio::test]
    async fn request_coalescing_deduplicates_concurrent_downloads() {
        let tmp = TempDir::new().unwrap();
        let pipeline = Arc::new(test_pipeline(tmp.path(), MediaPipelineConfig::default()));
        let png = Arc::new(make_png_bytes(256, 256, [90, 180, 250, 255]));

        let png_srv = Arc::clone(&png);
        let (base_url, hits) = spawn_mock_http_server(move |_path| {
            // Brief deterministic delay so all 8 concurrent callers coalesce on the leader.
            std::thread::sleep(Duration::from_millis(60));
            (200, "image/png", (*png_srv).clone(), true)
        })
        .await;

        let url = format!("{base_url}/icon.png");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let p = Arc::clone(&pipeline);
            let u = url.clone();
            handles.push(tokio::spawn(async move {
                p.fetch_remote(
                    &u,
                    MediaKind::Icon,
                    2,
                    Some("org.example.Coalesce"),
                    CancellationToken::new(),
                )
                .await
            }));
        }

        for h in handles {
            let img = h.await.unwrap().unwrap();
            assert_eq!(img.width, 128);
            assert_eq!(img.height, 128);
        }

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "8 concurrent fetches must coalesce into exactly 1 HTTP request"
        );
    }

    #[tokio::test]
    async fn metered_mode_skips_uncached_screenshots_but_serves_icons_and_cached() {
        let tmp = TempDir::new().unwrap();
        let pipeline = test_pipeline(tmp.path(), MediaPipelineConfig::default());
        let icon_png = Arc::new(make_png_bytes(128, 128, [255, 100, 0, 255]));
        let shot_png = Arc::new(make_png_bytes(640, 360, [0, 120, 255, 255]));

        let icon_srv = Arc::clone(&icon_png);
        let shot_srv = Arc::clone(&shot_png);
        let (base_url, hits) = spawn_mock_http_server(move |path| match path.as_str() {
            "/icon.png" => (200, "image/png", (*icon_srv).clone(), true),
            "/shot-cached.png" | "/shot-uncached.png" => {
                (200, "image/png", (*shot_srv).clone(), true)
            }
            "/missing.png" => (404, "text/plain", b"not found".to_vec(), true),
            "/captive.png" => (200, "text/html", b"<html>login</html>".to_vec(), true),
            _ => (404, "text/plain", Vec::new(), true),
        })
        .await;

        // Pre-populate one cached screenshot while unmetered.
        let cached_shot = pipeline
            .fetch_remote(
                &format!("{base_url}/shot-cached.png"),
                MediaKind::Screenshot,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(cached_shot.width, 480);
        assert_eq!(cached_shot.height, 270);

        // Enable metered mode: uncached screenshot must skip with 0 network hits.
        pipeline.set_metered(true);
        let before = hits.load(Ordering::SeqCst);
        let err = pipeline
            .fetch_remote(
                &format!("{base_url}/shot-uncached.png"),
                MediaKind::Screenshot,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaError::MeteredSkipped));
        assert_eq!(hits.load(Ordering::SeqCst), before);

        // Cached screenshot STILL succeeds on metered connection (even after L1 clear -> disk hit!).
        pipeline.texture_cache().clear();
        let disk_shot = pipeline
            .fetch_remote(
                &format!("{base_url}/shot-cached.png"),
                MediaKind::Screenshot,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(disk_shot.width, 480);
        assert_eq!(hits.load(Ordering::SeqCst), before);

        // Remote icon STILL fetches on metered connection.
        let icon = pipeline
            .fetch_remote(
                &format!("{base_url}/icon.png"),
                MediaKind::Icon,
                2,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(icon.width, 128);
        assert_eq!(hits.load(Ordering::SeqCst), before + 1);

        // 404 negative cache prevents repeated hits.
        let err_404 = pipeline
            .fetch_remote(
                &format!("{base_url}/missing.png"),
                MediaKind::Icon,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_404,
            MediaError::HttpStatus { status: 404, .. }
        ));
        let hits_after_404 = hits.load(Ordering::SeqCst);

        let err_neg = pipeline
            .fetch_remote(
                &format!("{base_url}/missing.png"),
                MediaKind::Icon,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_neg,
            MediaError::NegativeCached {
                http_status: 404,
                ..
            }
        ));
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_404);

        // Captive portal HTML returns InvalidContentType and never poisons cache.
        let err_html = pipeline
            .fetch_remote(
                &format!("{base_url}/captive.png"),
                MediaKind::Icon,
                1,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err_html, MediaError::InvalidContentType { .. }));
    }

    #[tokio::test]
    async fn cancellation_and_precache_home_icons_work_cleanly() {
        let tmp = TempDir::new().unwrap();
        let sw = tmp.path().join("sw/icons");
        fs::create_dir_all(sw.join("fedora/128x128")).unwrap();
        let local_png = make_png_bytes(256, 256, [30, 150, 70, 255]);
        fs::write(
            sw.join("fedora/128x128/org.example.LocalHome.png"),
            &local_png,
        )
        .unwrap();

        let remote_png = Arc::new(make_png_bytes(256, 256, [200, 50, 120, 255]));
        let remote_srv = Arc::clone(&remote_png);
        let (base_url, _hits) =
            spawn_mock_http_server(move |_path| (200, "image/png", (*remote_srv).clone(), true))
                .await;

        let disk = Arc::new(
            DiskMediaCache::open(DiskCacheConfig::with_limits(
                tmp.path().join("media"),
                tmp.path().join("state.db"),
                32 * 1024 * 1024,
                24 * 1024 * 1024,
                4 * 1024 * 1024,
            ))
            .unwrap(),
        );
        let tex = Arc::new(DecodedImageCache::new());
        let resolver = Arc::new(LocalIconResolver::from_base_dirs(&[sw], &[], &[]));
        let pipeline =
            MediaPipeline::new(disk, tex, resolver, MediaPipelineConfig::default()).unwrap();

        // Pre-cancelled token aborts immediately.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = pipeline
            .fetch_remote(
                &format!("{base_url}/slow.png"),
                MediaKind::Screenshot,
                2,
                None,
                cancelled,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaError::Cancelled));

        // Precache two HomeCardDto items (1 local, 1 remote).
        let cards = vec![
            HomeCardDto {
                app_id: 1,
                canonical_id: "org.example.LocalHome".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Local Home".to_string(),
                summary: "Local icon app".to_string(),
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                is_foss: true,
                primary_source: "fedora".to_string(),
                source_count: 1,
                installed: false,
                categories: Vec::new(),
            },
            HomeCardDto {
                app_id: 2,
                canonical_id: "org.example.RemoteHome".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Remote Home".to_string(),
                summary: "Remote icon app".to_string(),
                icon_local_path: None,
                icon_remote_url: Some(format!("{base_url}/remote-home.png")),
                accent_color_hex: None,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                is_foss: true,
                primary_source: "flathub".to_string(),
                source_count: 1,
                installed: false,
                categories: Vec::new(),
            },
        ];

        let report = pipeline
            .precache_home_icons(&cards, 2, CancellationToken::new())
            .await;
        assert_eq!(report.total, 2);
        assert_eq!(report.newly_transcoded, 2);
        assert_eq!(report.pinned, 2);
        assert_eq!(report.failed, 0);
        assert_eq!(report.webp_paths.len(), 2);
        for path in report.webp_paths.values() {
            assert!(path.is_file());
            assert_eq!(path.extension().and_then(|e| e.to_str()), Some("webp"));
        }

        // Second precache pass should report both as already_cached!
        let report2 = pipeline
            .precache_home_icons(&cards, 2, CancellationToken::new())
            .await;
        assert_eq!(report2.already_cached, 2);
        assert_eq!(report2.newly_transcoded, 0);
    }

    #[tokio::test]
    async fn inflight_screenshot_cancellation_and_concurrency_cap() {
        let tmp = TempDir::new().unwrap();
        let pipeline = Arc::new(test_pipeline(tmp.path(), MediaPipelineConfig::default()));
        let png = Arc::new(make_png_bytes(640, 360, [80, 90, 200, 255]));

        // Track active simultaneous screenshot fetches on the server.
        let active = Arc::new(AtomicUsize::new(0));
        let peak_active = Arc::new(AtomicUsize::new(0));
        let active_bg = Arc::clone(&active);
        let peak_bg = Arc::clone(&peak_active);
        let png_srv = Arc::clone(&png);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let active_r = Arc::clone(&active_bg);
                let peak_r = Arc::clone(&peak_bg);
                let body = (*png_srv).clone();
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 1024];
                    let n = socket.read(&mut req_buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");

                    if path == "/slow-cancel.png" {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    } else {
                        let cur = active_r.fetch_add(1, Ordering::SeqCst) + 1;
                        peak_r.fetch_max(cur, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        active_r.fetch_sub(1, Ordering::SeqCst);
                    }

                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        // 1. In-flight screenshot cancellation aborts far sooner than the 2s server stall.
        let token = CancellationToken::new();
        let cancel_trigger = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel_trigger.cancel();
        });
        let start = std::time::Instant::now();
        let err = pipeline
            .fetch_remote(
                &format!("http://{addr}/slow-cancel.png"),
                MediaKind::Screenshot,
                1,
                None,
                token,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaError::Cancelled));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "in-flight screenshot cancellation took too long: {:?}",
            start.elapsed()
        );

        // 2. Priority semaphore limits concurrent distinct screenshots to 2 slots.
        let mut tasks = Vec::new();
        for i in 0..6 {
            let p = Arc::clone(&pipeline);
            tasks.push(tokio::spawn(async move {
                p.fetch_remote(
                    &format!("http://{addr}/shot-{i}.png"),
                    MediaKind::Screenshot,
                    1,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
            }));
        }
        for t in tasks {
            let img = t.await.unwrap();
            assert_eq!(img.width, 480);
            assert_eq!(img.height, 270);
        }
        assert!(
            peak_active.load(Ordering::SeqCst) <= DEFAULT_SCREENSHOT_CONCURRENCY,
            "peak concurrent screenshot downloads ({}) exceeded semaphore cap ({})",
            peak_active.load(Ordering::SeqCst),
            DEFAULT_SCREENSHOT_CONCURRENCY
        );
    }
}
