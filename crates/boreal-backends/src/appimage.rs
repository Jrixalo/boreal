// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `LocalAppImageBackend`: ELF + Type2 SquashFS/DwarFS inspection, `libfuse.so.2` vs `libfuse3`
//! runtime probing, safe extraction with strict symlink-escape validation, `.desktop` + icon
//! integration into `$XDG_DATA_HOME/boreal/appimages/`, and SHA-256 verification.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::host::command_exists;
use crate::traits::{
    AppImageBackend, AppImageInfo, AppImageIntegrateOptions, AppImagePayloadKind, BackendBase,
    BackendHealth, FuseRuntimeSupport, ManagedAppImage,
};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use boreal_core::BackendCaps;
use boreal_core::paths::BorealPaths;
use directories::BaseDirs;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
const AI_TYPE1_MAGIC: &[u8; 3] = b"AI\x01";
const AI_TYPE2_MAGIC: &[u8; 3] = b"AI\x02";
const SQUASHFS_MAGIC_LE: &[u8; 4] = b"hsqs";
const SQUASHFS_MAGIC_BE: &[u8; 4] = b"sqsh";
const DWARFS_MAGIC: &[u8; 6] = b"DWARFS";

/// Managed AppImage backend with configurable storage directories for safe unit testing.
pub struct LocalAppImageBackend {
    appimages_dir: PathBuf,
    applications_dir: PathBuf,
    breaker: CircuitBreaker,
}

impl Default for LocalAppImageBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalAppImageBackend {
    pub fn new() -> Self {
        let boreal = BorealPaths::resolve();
        let applications_dir = BaseDirs::new()
            .map(|b| b.data_local_dir().join("applications"))
            .unwrap_or_else(|| boreal.data_dir.join("applications"));
        Self {
            appimages_dir: boreal.appimages_dir(),
            applications_dir,
            breaker: CircuitBreaker::new("appimage", CircuitConfig::default()),
        }
    }

    pub fn with_dirs(appimages_dir: PathBuf, applications_dir: PathBuf) -> Self {
        Self {
            appimages_dir,
            applications_dir,
            breaker: CircuitBreaker::new("appimage", CircuitConfig::default()),
        }
    }

    /// Probe host `libfuse.so.2` vs `libfuse3` and `fusermount`/`fusermount3` availability.
    pub fn probe_fuse_runtime() -> FuseRuntimeSupport {
        let has_fuse2 = [
            "/usr/lib64/libfuse.so.2",
            "/lib64/libfuse.so.2",
            "/usr/lib/libfuse.so.2",
            "/usr/lib/x86_64-linux-gnu/libfuse.so.2",
            "/usr/lib/aarch64-linux-gnu/libfuse.so.2",
        ]
        .iter()
        .any(|p| Path::new(p).exists());

        let has_fuse3 = [
            "/usr/lib64/libfuse3.so.4",
            "/usr/lib64/libfuse3.so.3",
            "/lib64/libfuse3.so.4",
            "/lib64/libfuse3.so.3",
            "/usr/lib/libfuse3.so.3",
        ]
        .iter()
        .any(|p| Path::new(p).exists());

        FuseRuntimeSupport {
            has_fuse2,
            has_fuse3,
            has_fusermount: command_exists("fusermount"),
            has_fusermount3: command_exists("fusermount3"),
        }
    }

    /// Inspect ELF header, AppImage Type 1/2 signature, SquashFS/DwarFS payload offset,
    /// FUSE runtime compatibility, and SHA-256 digest (strictly read-only).
    pub fn inspect_sync(&self, path: &Path) -> Result<AppImageInfo> {
        let meta = std::fs::metadata(path)
            .with_context(|| format!("AppImage file not found: {}", path.display()))?;
        let file_size = meta.len();
        let mut file = std::fs::File::open(path)?;

        let mut hdr = [0u8; 64];
        let hdr_n = file.read(&mut hdr)?;
        let is_elf = hdr_n >= 16 && &hdr[0..4] == ELF_MAGIC;
        let elf_bits = if is_elf {
            match hdr[4] {
                1 => 32,
                2 => 64,
                _ => 0,
            }
        } else {
            0
        };

        let appimage_type = if hdr_n >= 11 && &hdr[8..11] == AI_TYPE2_MAGIC {
            2
        } else if hdr_n >= 11 && &hdr[8..11] == AI_TYPE1_MAGIC {
            1
        } else {
            0
        };

        // Compute exact ELF section-table end offset where Type2 payload begins.
        let payload_offset = if is_elf && elf_bits == 64 && hdr_n >= 64 {
            let e_shoff = u64::from_le_bytes(hdr[40..48].try_into().unwrap_or([0; 8]));
            let e_shentsize = u16::from_le_bytes(hdr[58..60].try_into().unwrap_or([0; 2])) as u64;
            let e_shnum = u16::from_le_bytes(hdr[60..62].try_into().unwrap_or([0; 2])) as u64;
            e_shoff.saturating_add(e_shentsize.saturating_mul(e_shnum))
        } else if is_elf && elf_bits == 32 && hdr_n >= 52 {
            let e_shoff = u32::from_le_bytes(hdr[32..36].try_into().unwrap_or([0; 4])) as u64;
            let e_shentsize = u16::from_le_bytes(hdr[46..48].try_into().unwrap_or([0; 2])) as u64;
            let e_shnum = u16::from_le_bytes(hdr[48..50].try_into().unwrap_or([0; 2])) as u64;
            e_shoff.saturating_add(e_shentsize.saturating_mul(e_shnum))
        } else {
            0
        };

        let mut payload_kind = if appimage_type == 1 {
            AppImagePayloadKind::Type1Iso9660
        } else {
            AppImagePayloadKind::Unknown
        };

        if payload_offset > 0 && payload_offset + 6 <= file_size {
            file.seek(SeekFrom::Start(payload_offset))?;
            let mut magic = [0u8; 6];
            if file.read_exact(&mut magic).is_ok() {
                if &magic[0..4] == SQUASHFS_MAGIC_LE || &magic[0..4] == SQUASHFS_MAGIC_BE {
                    payload_kind = AppImagePayloadKind::Type2SquashFs;
                } else if &magic == DWARFS_MAGIC {
                    payload_kind = AppImagePayloadKind::Type2DwarFs;
                }
            }
        }

        // Compute full SHA-256 digest
        let sha256_hex = compute_file_sha256(path)?;
        let fuse_support = Self::probe_fuse_runtime();

        // Legacy FUSE2 Type2 SquashFS requires extraction when libfuse.so.2 is absent;
        // DwarFS / modern runtimes require FUSE3 or extraction.
        let requires_extraction = match payload_kind {
            AppImagePayloadKind::Type2DwarFs => !fuse_support.has_fuse3,
            AppImagePayloadKind::Type2SquashFs => {
                !fuse_support.has_fuse2 && !fuse_support.has_fuse3
            }
            AppImagePayloadKind::Type1Iso9660 => !fuse_support.has_fuse2,
            AppImagePayloadKind::Unknown => true,
        };

        // Honest 3.5x unpacked disk overhead estimate when extraction is required.
        let estimated_unpacked_bytes = file_size.saturating_mul(7) / 2;

        Ok(AppImageInfo {
            source_path: path.to_path_buf(),
            file_size,
            sha256_hex,
            is_elf,
            elf_bits,
            appimage_type,
            payload_kind,
            payload_offset,
            fuse_support,
            requires_extraction,
            estimated_unpacked_bytes,
        })
    }

    /// Validate an extracted directory tree strictly against symlink escapes (rejecting any
    /// symlink resolving outside `root`, whether via absolute paths or `..` traversal!).
    pub fn validate_extracted_tree_no_symlink_escape(root: &Path) -> Result<()> {
        let canon_root = std::fs::canonicalize(root).with_context(|| {
            format!("failed to canonicalize extraction root {}", root.display())
        })?;
        let mut stack = vec![canon_root.clone()];

        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)?.flatten() {
                let p = entry.path();
                let meta = std::fs::symlink_metadata(&p)?;
                if meta.file_type().is_symlink() {
                    let target = std::fs::read_link(&p)?;
                    if target.is_absolute() {
                        bail!(
                            "AppImage extraction blocked: absolute symlink '{}' -> '{}'",
                            p.display(),
                            target.display()
                        );
                    }
                    let resolved_norm =
                        normalize_lexical_join(p.parent().unwrap_or(&canon_root), &target);
                    if !resolved_norm.starts_with(&canon_root) {
                        bail!(
                            "AppImage extraction blocked: symlink escape '{}' -> '{}'",
                            p.display(),
                            target.display()
                        );
                    }
                    if let Ok(real) = std::fs::canonicalize(&p)
                        && !real.starts_with(&canon_root)
                    {
                        bail!(
                            "AppImage extraction blocked: canonical symlink escape '{}' -> '{}'",
                            p.display(),
                            real.display()
                        );
                    }
                } else if meta.is_dir() {
                    stack.push(p);
                }
            }
        }
        Ok(())
    }

    /// Re-compute and verify SHA-256 of an already-managed AppImage.
    pub fn verify_managed_sha256(&self, id: &str) -> Result<bool> {
        let manifest_path = self.appimages_dir.join(id).join("boreal-appimage.json");
        let managed: ManagedAppImage = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
        let actual = compute_file_sha256(&managed.binary_path)?;
        Ok(actual.eq_ignore_ascii_case(&managed.sha256_hex))
    }

    /// Safely integrate an AppImage (copying binary, verifying SHA-256, optional safe extraction
    /// with symlink-escape check, writing `.desktop` + manifest into `$XDG_DATA_HOME/boreal/appimages/`).
    pub async fn integrate_sync_or_extract(
        &self,
        path: &Path,
        opts: &AppImageIntegrateOptions,
    ) -> Result<ManagedAppImage> {
        let info = self.inspect_sync(path)?;
        if !info.is_elf {
            bail!(
                "file is not a valid ELF AppImage binary: {}",
                path.display()
            );
        }
        if let Some(expected) = &opts.expected_sha256
            && !info.sha256_hex.eq_ignore_ascii_case(expected.trim())
        {
            bail!(
                "AppImage SHA-256 mismatch: expected {}, got {}",
                expected.trim(),
                info.sha256_hex
            );
        }

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("appimage");
        let display_name = opts
            .display_name
            .clone()
            .unwrap_or_else(|| stem.to_string());
        let slug = sanitize_slug(&display_name);
        let short_hash = &info.sha256_hex[..12.min(info.sha256_hex.len())];
        let id = format!("{slug}-{short_hash}");

        std::fs::create_dir_all(&self.appimages_dir)?;
        std::fs::create_dir_all(&self.applications_dir)?;

        let staging_dir =
            self.appimages_dir
                .join(format!(".staging-{}-{}", id, Uuid::now_v7().simple()));
        let final_dir = self.appimages_dir.join(&id);
        std::fs::create_dir_all(&staging_dir)?;

        let staged_binary = staging_dir.join(format!("{slug}.AppImage"));
        std::fs::copy(path, &staged_binary)?;
        std::fs::set_permissions(&staged_binary, std::fs::Permissions::from_mode(0o755))?;

        let mut extracted_dir = None;
        let mut icon_path = None;
        let exec_target = final_dir.join(format!("{slug}.AppImage"));

        if opts.force_extract || info.requires_extraction {
            let extract_work = staging_dir.join("extract_work");
            std::fs::create_dir_all(&extract_work)?;
            let extract_out = tokio::process::Command::new(&staged_binary)
                .arg("--appimage-extract")
                .current_dir(&extract_work)
                .output()
                .await;
            if let Ok(out) = extract_out
                && out.status.success()
            {
                let squashfs_root = extract_work.join("squashfs-root");
                if squashfs_root.is_dir() {
                    Self::validate_extracted_tree_no_symlink_escape(&squashfs_root)?;
                    let final_squash = staging_dir.join("squashfs-root");
                    std::fs::rename(&squashfs_root, &final_squash)?;
                    let _ = std::fs::remove_dir_all(&extract_work);
                    icon_path = find_first_icon(&final_squash)
                        .map(|rel| final_dir.join("squashfs-root").join(rel));
                    extracted_dir = Some(final_dir.join("squashfs-root"));
                }
            } else {
                let _ = std::fs::remove_dir_all(&extract_work);
            }
        }

        let exec_cmd = if let Some(ref ext_dir) = extracted_dir {
            ext_dir.join("AppRun")
        } else {
            exec_target.clone()
        };

        let desktop_file_path = self
            .applications_dir
            .join(format!("boreal-appimage-{id}.desktop"));
        let desktop_body = render_safe_desktop_entry(
            &display_name,
            &exec_cmd,
            icon_path.as_deref(),
            &opts.desktop_exec_args,
        );
        std::fs::write(&desktop_file_path, desktop_body)?;

        let disk_bytes = compute_dir_bytes(&staging_dir);
        let managed = ManagedAppImage {
            id: id.clone(),
            name: display_name,
            binary_path: exec_target,
            extracted_dir,
            desktop_file_path,
            icon_path,
            sha256_hex: info.sha256_hex,
            payload_kind: info.payload_kind,
            installed_at: jiff::Timestamp::now().as_second(),
            disk_bytes,
        };
        std::fs::write(
            staging_dir.join("boreal-appimage.json"),
            serde_json::to_vec_pretty(&managed)?,
        )?;

        if final_dir.exists() {
            std::fs::remove_dir_all(&final_dir)?;
        }
        std::fs::rename(&staging_dir, &final_dir)?;
        Ok(managed)
    }
}

#[async_trait]
impl BackendBase for LocalAppImageBackend {
    fn id(&self) -> &'static str {
        "appimage"
    }

    fn display_name(&self) -> &'static str {
        "Managed AppImages"
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::CATALOG_BROWSE | BackendCaps::INSTALL_REMOVE | BackendCaps::LOCAL_FILE_INSTALL
    }

    fn health(&self) -> BackendHealth {
        self.breaker.health()
    }
}

#[async_trait]
impl AppImageBackend for LocalAppImageBackend {
    async fn inspect_file(&self, path: &Path) -> Result<AppImageInfo> {
        let p = path.to_path_buf();
        let dir = self.appimages_dir.clone();
        let apps = self.applications_dir.clone();
        tokio::task::spawn_blocking(move || {
            LocalAppImageBackend::with_dirs(dir, apps).inspect_sync(&p)
        })
        .await
        .map_err(|e| anyhow!("inspect task failed: {e}"))?
    }

    async fn integrate(
        &self,
        path: &Path,
        opts: &AppImageIntegrateOptions,
    ) -> Result<ManagedAppImage> {
        self.integrate_sync_or_extract(path, opts).await
    }

    async fn list_managed(&self) -> Result<Vec<ManagedAppImage>> {
        let mut out = Vec::new();
        if !self.appimages_dir.is_dir() {
            return Ok(out);
        }
        for entry in std::fs::read_dir(&self.appimages_dir)?.flatten() {
            let manifest = entry.path().join("boreal-appimage.json");
            if manifest.is_file()
                && let Ok(bytes) = std::fs::read(&manifest)
                && let Ok(item) = serde_json::from_slice::<ManagedAppImage>(&bytes)
            {
                out.push(item);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn uninstall(&self, id: &str, _delete_data: bool) -> Result<bool> {
        if id.contains('/') || id.contains("..") {
            bail!("invalid AppImage id '{id}'");
        }
        let dir = self.appimages_dir.join(id);
        let desktop = self
            .applications_dir
            .join(format!("boreal-appimage-{id}.desktop"));
        let mut removed = false;
        if desktop.is_file() {
            std::fs::remove_file(&desktop)?;
            removed = true;
        }
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
            removed = true;
        }
        Ok(removed)
    }
}

pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn normalize_lexical_join(base: &Path, rel: &Path) -> PathBuf {
    let mut out = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(seg) => out.push(seg),
            std::path::Component::RootDir => out = PathBuf::from("/"),
            std::path::Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    out
}

fn sanitize_slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "appimage".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn render_safe_desktop_entry(
    name: &str,
    exec_path: &Path,
    icon_path: Option<&Path>,
    extra_args: &[String],
) -> String {
    let safe_name: String = name.chars().filter(|c| !c.is_control()).collect();
    let exec_quoted = format!(
        "\"{}\"",
        exec_path.display().to_string().replace('"', "\\\"")
    );
    let args_str = extra_args
        .iter()
        .map(|a| a.replace(['\n', '\r'], ""))
        .collect::<Vec<_>>()
        .join(" ");
    let exec_line = if args_str.is_empty() {
        exec_quoted
    } else {
        format!("{exec_quoted} {args_str}")
    };
    let icon_line = icon_path
        .map(|p| format!("Icon={}\n", p.display()))
        .unwrap_or_else(|| "Icon=application-x-executable\n".to_string());

    format!(
        "[Desktop Entry]\nType=Application\nName={safe_name}\nExec={exec_line}\nTryExec={}\n{icon_line}Terminal=false\nCategories=Utility;\nX-Boreal-Managed=true\n",
        exec_path.display()
    )
}

fn find_first_icon(root: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(root).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file()
            && let Some(ext) = p.extension().and_then(|e| e.to_str())
            && matches!(ext, "svg" | "png")
        {
            return Some(PathBuf::from(entry.file_name()));
        }
    }
    None
}

fn compute_dir_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if let Ok(m) = std::fs::symlink_metadata(&p) {
                if m.is_dir() {
                    stack.push(p);
                } else if m.is_file() {
                    total = total.saturating_add(m.len());
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn build_synthetic_type2_appimage(payload_magic: &[u8]) -> Vec<u8> {
        // Minimal 64-byte ELF64 header with AI\x02 at bytes 8..11 and section table ending at 64.
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(ELF_MAGIC);
        buf[4] = 2; // ELFCLASS64
        buf[5] = 1; // little endian
        buf[8..11].copy_from_slice(AI_TYPE2_MAGIC);
        // e_shoff = 64, e_shentsize = 0, e_shnum = 0 -> payload starts at offset 64
        buf[40..48].copy_from_slice(&64u64.to_le_bytes());
        buf.extend_from_slice(payload_magic);
        buf.extend_from_slice(&[0u8; 128]);
        buf
    }

    #[tokio::test]
    async fn inspects_type2_squashfs_and_dwarfs_and_integrates_with_sha256() {
        let tmp = TempDir::new().unwrap();
        let backend = LocalAppImageBackend::with_dirs(
            tmp.path().join("appimages"),
            tmp.path().join("applications"),
        );

        let sq_path = tmp.path().join("DemoTool.AppImage");
        std::fs::write(&sq_path, build_synthetic_type2_appimage(b"hsqs00")).unwrap();
        let info = backend.inspect_file(&sq_path).await.unwrap();
        assert!(info.is_elf);
        assert_eq!(info.elf_bits, 64);
        assert_eq!(info.appimage_type, 2);
        assert_eq!(info.payload_kind, AppImagePayloadKind::Type2SquashFs);
        assert_eq!(info.payload_offset, 64);

        let dw_path = tmp.path().join("DwarfsTool.AppImage");
        std::fs::write(&dw_path, build_synthetic_type2_appimage(b"DWARFS")).unwrap();
        let dw_info = backend.inspect_file(&dw_path).await.unwrap();
        assert_eq!(dw_info.payload_kind, AppImagePayloadKind::Type2DwarFs);

        // Wrong SHA-256 must fail
        let bad = backend
            .integrate(
                &sq_path,
                &AppImageIntegrateOptions {
                    expected_sha256: Some("0000".to_string()),
                    ..Default::default()
                },
            )
            .await;
        assert!(bad.is_err());

        // Matching SHA-256 integrates cleanly and verifies
        let managed = backend
            .integrate(
                &sq_path,
                &AppImageIntegrateOptions {
                    display_name: Some("Demo Tool".to_string()),
                    expected_sha256: Some(info.sha256_hex.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(managed.desktop_file_path.is_file());
        assert!(backend.verify_managed_sha256(&managed.id).unwrap());
        assert_eq!(backend.list_managed().await.unwrap().len(), 1);
        assert!(backend.uninstall(&managed.id, true).await.unwrap());
    }

    #[test]
    fn blocks_symlink_escape_during_extraction_validation() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("squashfs-root");
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::write(root.join("usr/bin/app"), b"ok").unwrap();
        std::os::unix::fs::symlink("app", root.join("usr/bin/alias")).unwrap();
        assert!(LocalAppImageBackend::validate_extracted_tree_no_symlink_escape(&root).is_ok());

        // Relative escape outside root must fail
        std::os::unix::fs::symlink("../../../etc/passwd", root.join("usr/bin/evil")).unwrap();
        assert!(LocalAppImageBackend::validate_extracted_tree_no_symlink_escape(&root).is_err());
    }
}
