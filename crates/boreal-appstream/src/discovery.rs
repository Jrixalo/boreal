// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Live Fedora 45 AppStream catalog discovery (RPM + System & User Flatpak)
//! and fast `(mtime_ns, file_size, blake3_hex)` fingerprinting for incremental sync skipping.
//!
//! Key live-verified invariants:
//! - RPM catalogs are discovered from `/usr/share/swcatalog/xml/`, `/var/cache/swcatalog/xml/`,
//!   and `/usr/share/app-info/xmls/` with icons under `/usr/share/swcatalog/icons/<origin>/{128x128,64x64}/`.
//! - Flatpak catalogs are discovered across BOTH System (`/var/lib/flatpak/appstream`)
//!   and User (`$XDG_DATA_HOME/flatpak/appstream`) installations, probing BOTH:
//!   - Flathub OSTree layout (`active/appstream.xml`, `active/appstream.xml.gz`, `active/icons/`)
//!   - Fedora OCI layout (`appstream.xml`, `appstream.xml.gz`, `icons/` — NO `active/` symlink!)
//! - Flatpak origin is ALWAYS keyed by the remote directory name (`flathub`, `fedora`,
//!   `fedora-testing`) — NEVER trusted from XML `<components origin="flatpak">`.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use boreal_core::paths::{SWCATALOG_ICONS_DIRS, SWCATALOG_XML_DIRS};
use boreal_core::{InstallScope, SourceKind};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::AppStreamError;

/// Default system Flatpak AppStream directory on Fedora.
pub const SYSTEM_FLATPAK_APPSTREAM_DIR: &str = "/var/lib/flatpak/appstream";

/// Fast incremental sync fingerprint for an AppStream catalog file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    pub mtime_ns: i64,
    pub file_size: u64,
    pub blake3_hex: String,
}

/// A discovered AppStream catalog source ready for streaming ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSource {
    /// Stable catalog identifier, e.g. `"rpm:fedora"`, `"flatpak:system:flathub"`,
    /// `"flatpak:system:fedora"`, `"flatpak:user:flathub"`.
    pub source_id: String,
    /// Authoritative origin name (remote directory name for Flatpak; stem for RPM).
    /// NEVER taken from `<components origin="flatpak">`.
    pub origin: String,
    pub source_kind: SourceKind,
    pub scope: InstallScope,
    pub xml_path: PathBuf,
    /// Existing icon directories in preferred resolution order (128x128@2 -> 128x128 -> 64x64@2 -> 64x64).
    pub icon_dirs: Vec<PathBuf>,
    pub fingerprint: Option<FileFingerprint>,
}

/// Map `std::env::consts::ARCH` to Flatpak's canonical architecture directory name.
pub fn native_flatpak_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        "powerpc64" => "ppc64le",
        "riscv64" => "riscv64",
        "s390x" => "s390x",
        "arm" => "arm",
        "x86" => "i386",
        other => other,
    }
}

/// Compute `(mtime_ns, file_size, blake3_hex)` for a file by streaming 64 KiB chunks.
pub fn fingerprint_file(path: &Path) -> Result<FileFingerprint, AppStreamError> {
    let meta = fs::metadata(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    let mtime_ns = metadata_mtime_ns(&meta);
    let file_size = meta.len();

    let file = File::open(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = blake3::Hasher::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|source| AppStreamError::IoPath {
                path: path.to_path_buf(),
                source,
            })?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }

    Ok(FileFingerprint {
        mtime_ns,
        file_size,
        blake3_hex: hasher.finalize().to_hex().to_string(),
    })
}

/// Fast `<1 ms` stat-only check to skip re-hashing unchanged catalog files.
pub fn quick_stat_changed(
    path: &Path,
    prev_mtime_ns: i64,
    prev_file_size: u64,
) -> Result<bool, AppStreamError> {
    let meta = fs::metadata(path).map_err(|source| AppStreamError::IoPath {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(metadata_mtime_ns(&meta) != prev_mtime_ns || meta.len() != prev_file_size)
}

fn metadata_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Discover all RPM and Flatpak (System + User) AppStream catalogs on the live host.
pub fn discover_all_catalogs(compute_fingerprints: bool) -> Vec<CatalogSource> {
    let mut sources = discover_rpm_catalogs(compute_fingerprints);
    sources.extend(discover_flatpak_catalogs(compute_fingerprints));
    sources
}

/// Discover RPM AppStream XML catalogs from Fedora's standard `swcatalog` / `app-info` directories.
pub fn discover_rpm_catalogs(compute_fingerprints: bool) -> Vec<CatalogSource> {
    let xml_dirs: Vec<PathBuf> = SWCATALOG_XML_DIRS.iter().map(PathBuf::from).collect();
    let mut icon_roots: Vec<PathBuf> = SWCATALOG_ICONS_DIRS.iter().map(PathBuf::from).collect();
    icon_roots.push(PathBuf::from("/usr/share/app-info/icons"));
    discover_rpm_catalogs_in(&xml_dirs, &icon_roots, compute_fingerprints)
}

/// Discover RPM AppStream XML catalogs under custom directories (for testing or chroot inspection).
pub fn discover_rpm_catalogs_in(
    xml_dirs: &[PathBuf],
    icon_roots: &[PathBuf],
    compute_fingerprints: bool,
) -> Vec<CatalogSource> {
    let mut sources = Vec::new();
    let mut seen_paths = BTreeSet::new();

    for dir in xml_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_appstream_xml_filename(p))
            .collect();
        files.sort();

        for xml_path in files {
            if !seen_paths.insert(xml_path.clone()) {
                continue;
            }
            let origin = strip_xml_extensions(&xml_path);
            if origin.is_empty() {
                continue;
            }
            let icon_dirs = resolve_rpm_icon_dirs(icon_roots, &origin);
            let fingerprint = if compute_fingerprints {
                fingerprint_file(&xml_path).ok()
            } else {
                None
            };

            let source_id = format!("rpm:{origin}");
            debug!(%source_id, path = %xml_path.display(), icons = icon_dirs.len(), "discovered RPM AppStream catalog");

            sources.push(CatalogSource {
                source_id,
                origin,
                source_kind: SourceKind::Rpm,
                scope: InstallScope::System,
                xml_path,
                icon_dirs,
                fingerprint,
            });
        }
    }

    sources
}

/// Discover Flatpak AppStream catalogs for BOTH System (`/var/lib/flatpak/appstream`)
/// and User (`$XDG_DATA_HOME/flatpak/appstream`) installations on the native architecture.
pub fn discover_flatpak_catalogs(compute_fingerprints: bool) -> Vec<CatalogSource> {
    let arch = native_flatpak_arch();
    let mut sources = Vec::new();

    let system_root = PathBuf::from(SYSTEM_FLATPAK_APPSTREAM_DIR);
    sources.extend(discover_flatpak_catalogs_in(
        &system_root,
        InstallScope::System,
        arch,
        compute_fingerprints,
    ));

    if let Some(user_root) = resolve_user_flatpak_appstream_dir() {
        sources.extend(discover_flatpak_catalogs_in(
            &user_root,
            InstallScope::User,
            arch,
            compute_fingerprints,
        ));
    }

    sources
}

/// Discover Flatpak AppStream catalogs under a specific `appstream` root directory.
///
/// Deterministic probe order per `<root>/<remote>/<arch>/`:
/// 1. `active/appstream.xml` (Flathub OSTree uncompressed)
/// 2. `active/appstream.xml.gz` (Flathub OSTree gzip)
/// 3. `active/appstream.xml.zst` (OSTree zstd)
/// 4. `appstream.xml` (Fedora OCI / direct uncompressed)
/// 5. `appstream.xml.gz` (Fedora OCI gzip — NO `active/` symlink!)
/// 6. `appstream.xml.zst` (direct zstd)
pub fn discover_flatpak_catalogs_in(
    appstream_root: &Path,
    scope: InstallScope,
    arch: &str,
    compute_fingerprints: bool,
) -> Vec<CatalogSource> {
    let Ok(entries) = fs::read_dir(appstream_root) else {
        return Vec::new();
    };

    let mut remotes: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_string();
            if name.starts_with('.') {
                return None;
            }
            Some((name, path))
        })
        .collect();
    remotes.sort_by(|a, b| a.0.cmp(&b.0));

    let mut sources = Vec::new();

    for (remote_name, remote_dir) in remotes {
        let arch_dir = remote_dir.join(arch);
        if !arch_dir.is_dir() {
            continue;
        }

        let Some((xml_path, icon_base_dir)) = probe_flatpak_arch_dir(&arch_dir) else {
            continue;
        };

        let icon_dirs = collect_sized_icon_dirs(&icon_base_dir);
        let fingerprint = if compute_fingerprints {
            fingerprint_file(&xml_path).ok()
        } else {
            None
        };

        let source_id = format!("flatpak:{}:{}", scope.as_str(), remote_name);
        debug!(
            %source_id,
            origin = %remote_name,
            path = %xml_path.display(),
            icons = icon_dirs.len(),
            "discovered Flatpak AppStream catalog"
        );

        // Origin is ALWAYS the remote directory name — never XML <components origin="flatpak">.
        sources.push(CatalogSource {
            source_id,
            origin: remote_name,
            source_kind: SourceKind::Flatpak,
            scope,
            xml_path,
            icon_dirs,
            fingerprint,
        });
    }

    sources
}

/// Deterministic probe order supporting BOTH OSTree (`active/...`) and Fedora OCI (direct) layouts.
fn probe_flatpak_arch_dir(arch_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    const PROBES: &[(&str, &str)] = &[
        ("active/appstream.xml", "active/icons"),
        ("active/appstream.xml.gz", "active/icons"),
        ("active/appstream.xml.zst", "active/icons"),
        ("appstream.xml", "icons"),
        ("appstream.xml.gz", "icons"),
        ("appstream.xml.zst", "icons"),
    ];

    for &(xml_rel, icons_rel) in PROBES {
        let xml_path = arch_dir.join(xml_rel);
        if xml_path.is_file() {
            return Some((xml_path, arch_dir.join(icons_rel)));
        }
    }
    None
}

fn resolve_user_flatpak_appstream_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("flatpak/appstream"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/flatpak/appstream"))
}

fn resolve_rpm_icon_dirs(icon_roots: &[PathBuf], origin: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in icon_roots {
        let origin_dir = root.join(origin);
        for d in collect_sized_icon_dirs(&origin_dir) {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs
}

fn collect_sized_icon_dirs(base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for sub in ["128x128@2", "128x128", "64x64@2", "64x64"] {
        let candidate = base.join(sub);
        if candidate.is_dir() {
            out.push(candidate);
        }
    }
    if out.is_empty() && base.is_dir() {
        out.push(base.to_path_buf());
    }
    out
}

fn is_appstream_xml_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".xml") || lower.ends_with(".xml.gz") || lower.ends_with(".xml.zst")
}

fn strip_xml_extensions(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    for suffix in [".xml.zst", ".xml.gz", ".xml", ".XML.ZST", ".XML.GZ", ".XML"] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    name.to_string()
}
