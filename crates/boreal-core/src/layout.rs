// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Filesystem & boot layout probe (`/proc/self/mountinfo`) for safe OS snapshot classification.
//!
//! Live Fedora Workstation uses Btrfs (`subvol=/root`) paired with a separate `ext4` `/boot`
//! partition. Rolling back `/` without `/boot` desynchronizes kernels and `/usr/lib/modules`,
//! so `LayoutProbe` classifies that layout honestly as `SystemSnapshotSupport::UnsafeSplitBoot`
//! while still permitting safe Btrfs CoW app-data snapshots under `~/.var/app`.

use crate::model::SystemSnapshotSupport;
use crate::paths::OSTREE_BOOTED_MARKER;
use std::path::Path;

/// A single parsed line from Linux `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub mount_id: u32,
    pub parent_id: u32,
    pub major_minor: String,
    pub root: String,
    pub mount_point: String,
    pub mount_options: String,
    pub fs_type: String,
    pub source: String,
    pub super_options: String,
}

/// Probe host deployment & mount topology to determine whether OS-level snapshots are safe.
pub struct LayoutProbe;

impl LayoutProbe {
    /// Inspect the live running Linux host (`/run/ostree-booted`, `/proc/self/mountinfo`,
    /// Snapper root config, and `grub-btrfs` presence).
    pub fn detect() -> SystemSnapshotSupport {
        let has_ostree = Path::new(OSTREE_BOOTED_MARKER).exists();
        if has_ostree {
            return SystemSnapshotSupport::NativeAtomicDeployments;
        }

        let mountinfo = match std::fs::read_to_string("/proc/self/mountinfo") {
            Ok(s) => s,
            Err(_) => {
                return SystemSnapshotSupport::UnsupportedFilesystem {
                    root_fstype: "unknown".to_string(),
                };
            }
        };

        let has_snapper = Path::new("/etc/snapper/configs/root").exists();
        let has_grub_btrfs = Path::new("/usr/lib/systemd/system/grub-btrfsd.service").exists()
            || Path::new("/etc/grub.d/41_snapshots-btrfs").exists()
            || Path::new("/usr/bin/grub-btrfsd").exists();

        parse_mountinfo_detailed(&mountinfo, false, has_snapper, has_grub_btrfs)
    }

    /// Parse `/proc/self/mountinfo` into structured [`MountEntry`] rows.
    pub fn parse_entries(mountinfo: &str) -> Vec<MountEntry> {
        parse_mountinfo_entries(mountinfo)
    }
}

/// Parse `/proc/self/mountinfo` contents and classify OS snapshot safety.
///
/// Assumes `has_grub_btrfs == has_snapper`; use [`parse_mountinfo_detailed`] when
/// `grub-btrfs` presence is probed independently.
pub fn parse_mountinfo(
    mountinfo: &str,
    has_ostree: bool,
    has_snapper: bool,
) -> SystemSnapshotSupport {
    parse_mountinfo_detailed(mountinfo, has_ostree, has_snapper, has_snapper)
}

/// Parse `/proc/self/mountinfo` contents with explicit `grub-btrfs` indicator.
pub fn parse_mountinfo_detailed(
    mountinfo: &str,
    has_ostree: bool,
    has_snapper: bool,
    has_grub_btrfs: bool,
) -> SystemSnapshotSupport {
    if has_ostree {
        return SystemSnapshotSupport::NativeAtomicDeployments;
    }

    let entries = parse_mountinfo_entries(mountinfo);
    // For stacked mounts on the same path, the last mount entry in mountinfo is active.
    let root_mount = entries.iter().rev().find(|e| e.mount_point == "/");
    let boot_mount = entries.iter().rev().find(|e| e.mount_point == "/boot");

    let Some(root) = root_mount else {
        return SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: "unknown".to_string(),
        };
    };

    if root.fs_type != "btrfs" {
        return SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: root.fs_type.clone(),
        };
    }

    if let Some(boot) = boot_mount {
        let same_unified_btrfs =
            boot.fs_type == "btrfs" && boot.source == root.source && boot.root == root.root;
        if !same_unified_btrfs {
            let reason = if boot.fs_type != "btrfs" {
                format!(
                    "/ is on btrfs ({}) while /boot is a separate {} partition ({}); \
                     rolling back / without /boot desynchronizes kernels and /usr/lib/modules.",
                    root.source, boot.fs_type, boot.source
                )
            } else {
                format!(
                    "/boot is mounted from a separate btrfs subvolume/device ({} root {}) \
                     outside root snapshot tree ({} root {}); kernel rollback would desynchronize.",
                    boot.source, boot.root, root.source, root.root
                )
            };
            return SystemSnapshotSupport::UnsafeSplitBoot {
                root_fstype: root.fs_type.clone(),
                boot_fstype: boot.fs_type.clone(),
                reason,
            };
        }
    }

    if has_snapper {
        SystemSnapshotSupport::VerifiedUnifiedBtrfs {
            snapper_config: "root".to_string(),
            has_grub_btrfs,
        }
    } else {
        SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: "btrfs (snapper not configured)".to_string(),
        }
    }
}

/// Parse `/proc/self/mountinfo` lines into [`MountEntry`] records.
pub fn parse_mountinfo_entries(mountinfo: &str) -> Vec<MountEntry> {
    let mut entries = Vec::new();
    for line in mountinfo.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split(' ').collect();
        if tokens.len() < 10 {
            continue;
        }
        let Some(sep_idx) = tokens.iter().position(|&t| t == "-") else {
            continue;
        };
        if sep_idx < 6 || sep_idx + 3 >= tokens.len() {
            continue;
        }

        let Ok(mount_id) = tokens[0].parse::<u32>() else {
            continue;
        };
        let Ok(parent_id) = tokens[1].parse::<u32>() else {
            continue;
        };

        entries.push(MountEntry {
            mount_id,
            parent_id,
            major_minor: tokens[2].to_string(),
            root: unescape_mountinfo_path(tokens[3]),
            mount_point: unescape_mountinfo_path(tokens[4]),
            mount_options: tokens[5].to_string(),
            fs_type: tokens[sep_idx + 1].to_string(),
            source: unescape_mountinfo_path(tokens[sep_idx + 2]),
            super_options: tokens[sep_idx + 3].to_string(),
        });
    }
    entries
}

/// Decode kernel octal escapes (`\040`, `\011`, `\012`, `\134`) in mountinfo paths.
fn unescape_mountinfo_path(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let d1 = bytes[i + 1];
            let d2 = bytes[i + 2];
            let d3 = bytes[i + 3];
            if (b'0'..=b'3').contains(&d1)
                && (b'0'..=b'7').contains(&d2)
                && (b'0'..=b'7').contains(&d3)
            {
                let val = ((d1 - b'0') << 6) | ((d2 - b'0') << 3) | (d3 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEDORA_45_WORKSTATION_MOUNTINFO: &str = "\
46 1 0:38 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,seclabel,compress=zstd:1,ssd,discard=async,space_cache=v2,subvolid=257,subvol=/root
63 46 0:38 /home /home rw,relatime shared:164 - btrfs /dev/nvme0n1p3 rw,seclabel,compress=zstd:1,ssd,discard=async,space_cache=v2,subvolid=256,subvol=/home
73 46 259:2 / /boot rw,relatime shared:169 - ext4 /dev/nvme0n1p2 rw,seclabel,stripe=16
130 73 259:1 / /boot/efi rw,relatime shared:174 - vfat /dev/nvme0n1p1 rw,fmask=0077,dmask=0077";

    #[test]
    fn detects_fedora_45_split_boot_as_unsafe() {
        let support = parse_mountinfo(FEDORA_45_WORKSTATION_MOUNTINFO, false, true);
        match support {
            SystemSnapshotSupport::UnsafeSplitBoot {
                root_fstype,
                boot_fstype,
                reason,
            } => {
                assert_eq!(root_fstype, "btrfs");
                assert_eq!(boot_fstype, "ext4");
                assert!(reason.contains("desynchronizes"));
            }
            other => panic!("expected UnsafeSplitBoot, got {other:?}"),
        }
    }

    #[test]
    fn detects_atomic_ostree_deployments() {
        let support = parse_mountinfo(FEDORA_45_WORKSTATION_MOUNTINFO, true, false);
        assert!(matches!(
            support,
            SystemSnapshotSupport::NativeAtomicDeployments
        ));
    }

    #[test]
    fn detects_ext4_root_as_unsupported() {
        let ext4_mountinfo = "\
29 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw,seclabel
30 29 259:1 / /boot/efi rw,relatime shared:2 - vfat /dev/nvme0n1p1 rw";
        let support = parse_mountinfo(ext4_mountinfo, false, true);
        match support {
            SystemSnapshotSupport::UnsupportedFilesystem { root_fstype } => {
                assert_eq!(root_fstype, "ext4");
            }
            other => panic!("expected UnsupportedFilesystem, got {other:?}"),
        }
    }

    #[test]
    fn detects_unified_btrfs_with_snapper() {
        let unified = "\
46 1 0:38 /@ / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@
63 46 0:38 /@home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw,subvol=/@home
130 46 259:1 / /boot/efi rw,relatime shared:3 - vfat /dev/nvme0n1p1 rw";
        let support = parse_mountinfo_detailed(unified, false, true, true);
        match support {
            SystemSnapshotSupport::VerifiedUnifiedBtrfs {
                snapper_config,
                has_grub_btrfs,
            } => {
                assert_eq!(snapper_config, "root");
                assert!(has_grub_btrfs);
            }
            other => panic!("expected VerifiedUnifiedBtrfs, got {other:?}"),
        }

        // Without snapper configured, still refuses broken OS rollback.
        let no_snapper = parse_mountinfo_detailed(unified, false, false, false);
        assert!(matches!(
            no_snapper,
            SystemSnapshotSupport::UnsupportedFilesystem { .. }
        ));
    }

    #[test]
    fn detects_separate_btrfs_boot_subvolume_as_unsafe() {
        let split_subvol = "\
46 1 0:38 /@ / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@
73 46 0:38 /@boot /boot rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw,subvol=/@boot";
        let support = parse_mountinfo(split_subvol, false, true);
        assert!(matches!(
            support,
            SystemSnapshotSupport::UnsafeSplitBoot { .. }
        ));
    }

    #[test]
    fn unescapes_octal_spaces() {
        let line = "99 46 0:38 / /mnt/my\\040drive rw shared:1 - ext4 /dev/sdb1 rw";
        let entries = parse_mountinfo_entries(line);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].mount_point, "/mnt/my drive");
    }

    #[test]
    fn live_host_probe_succeeds() {
        let live = LayoutProbe::detect();
        // On live Fedora 45 Workstation (`/` btrfs, `/boot` ext4), this is UnsafeSplitBoot,
        // and on any Linux host it must produce a valid deterministic variant without panicking.
        match &live {
            SystemSnapshotSupport::UnsafeSplitBoot {
                root_fstype,
                boot_fstype,
                ..
            } => {
                assert_eq!(root_fstype, "btrfs");
                assert!(!boot_fstype.is_empty());
            }
            SystemSnapshotSupport::NativeAtomicDeployments
            | SystemSnapshotSupport::UnsupportedFilesystem { .. }
            | SystemSnapshotSupport::VerifiedUnifiedBtrfs { .. } => {}
        }
    }
}
