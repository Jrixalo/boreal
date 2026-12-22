//! Live Fedora host mode, D-Bus service, developer tool, and Btrfs/split-`/boot` detection.

use boreal_core::paths::OSTREE_BOOTED_MARKER;
use boreal_core::{HostMode, HostProfile, SystemSnapshotSupport};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Parsed fields from `/etc/os-release`.
#[derive(Debug, Clone, Default)]
pub struct OsReleaseInfo {
    pub id: String,
    pub name: String,
    pub version_id: String,
    pub variant_id: String,
    pub image_id: String,
    pub ostree_version: String,
    pub fields: BTreeMap<String, String>,
}

/// Parsed mount entry from `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfoEntry {
    pub mount_point: String,
    pub root: String,
    pub fstype: String,
    pub mount_source: String,
    pub super_options: String,
}

/// Deterministic live host detector.
pub struct HostProbe;

impl HostProbe {
    /// Detect the complete `HostProfile` of the live system (strictly read-only).
    pub async fn detect() -> HostProfile {
        let is_ostree = Path::new(OSTREE_BOOTED_MARKER).exists();
        let os_release = read_os_release(Path::new("/etc/os-release"));

        let activatable = query_system_dbus_services().await;
        let has_dnf5daemon = has_dbus_service(&activatable, "org.rpm.dnf.v0");
        let has_rpm_ostree = has_dbus_service(&activatable, "org.projectatomic.rpmostree1");
        let has_fwupd = has_dbus_service(&activatable, "org.freedesktop.fwupd");

        let has_bootc = Path::new("/usr/bin/bootc").is_file();
        let has_flatpak = command_exists("flatpak");
        let has_homebrew =
            Path::new("/home/linuxbrew/.linuxbrew/bin/brew").is_file() || command_exists("brew");
        let has_distrobox = command_exists("distrobox");
        let has_toolbox = command_exists("toolbox");
        let has_mise = command_exists("mise") || user_local_bin_exists("mise");
        let has_sysext = command_exists("systemd-sysext");

        let bootc_has_image = if is_ostree && has_bootc {
            probe_bootc_has_booted_image().await
        } else {
            false
        };

        let mode = classify_host_mode(
            is_ostree,
            &os_release,
            has_bootc,
            bootc_has_image,
            has_rpm_ostree,
        );

        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("DESKTOP_SESSION").ok())
            .unwrap_or_else(|| "unknown".to_string());

        let is_wayland = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
            || std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false);

        let mountinfo_raw = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let has_snapper_root = Path::new("/etc/snapper/configs/root").is_file();
        let has_grub_btrfs =
            command_exists("grub-btrfsd") || Path::new("/etc/grub.d/41_snapshots-btrfs").is_file();

        let snapshot_support =
            classify_snapshot_support(is_ostree, &mountinfo_raw, has_snapper_root, has_grub_btrfs);

        HostProfile {
            mode,
            os_name: if os_release.name.is_empty() {
                "Linux".to_string()
            } else {
                os_release.name
            },
            version_id: os_release.version_id,
            variant_id: os_release.variant_id,
            arch: std::env::consts::ARCH.to_string(),
            desktop,
            is_wayland,
            has_dnf5daemon,
            has_flatpak,
            has_fwupd,
            has_rpm_ostree,
            has_bootc,
            has_homebrew,
            has_distrobox,
            has_toolbox,
            has_mise,
            has_sysext,
            snapshot_support,
        }
    }
}

/// Parse `/etc/os-release` key=value lines cleanly (stripping quotes).
pub fn parse_os_release(content: &str) -> OsReleaseInfo {
    let mut info = OsReleaseInfo::default();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = unquote_env_value(v.trim());
        info.fields.insert(key.to_string(), val.clone());
        match key {
            "ID" => info.id = val,
            "NAME" => info.name = val,
            "VERSION_ID" => info.version_id = val,
            "VARIANT_ID" => info.variant_id = val,
            "IMAGE_ID" => info.image_id = val,
            "OSTREE_VERSION" => info.ostree_version = val,
            _ => {}
        }
    }
    info
}

fn read_os_release(path: &Path) -> OsReleaseInfo {
    std::fs::read_to_string(path)
        .map(|raw| parse_os_release(&raw))
        .unwrap_or_default()
}

fn unquote_env_value(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        raw.to_string()
    }
}

/// Deterministic host mode classifier matching the Master Plan §3.2 matrix.
pub fn classify_host_mode(
    is_ostree: bool,
    os_release: &OsReleaseInfo,
    has_bootc: bool,
    bootc_has_image: bool,
    has_rpm_ostree: bool,
) -> HostMode {
    if !is_ostree {
        return HostMode::MutableFedora;
    }

    let ublue_haystack = format!(
        "{} {} {} {}",
        os_release.image_id, os_release.ostree_version, os_release.variant_id, os_release.id
    )
    .to_ascii_lowercase();

    if ublue_haystack.contains("bazzite")
        || ublue_haystack.contains("bluefin")
        || ublue_haystack.contains("aurora")
        || ublue_haystack.contains("ublue")
    {
        return HostMode::UniversalBlue;
    }

    if has_bootc && (bootc_has_image || !has_rpm_ostree) {
        HostMode::AtomicBootc
    } else {
        HostMode::AtomicRpmOstree
    }
}

/// Parse Linux `/proc/self/mountinfo` entries safely (splitting on the ` - ` separator).
pub fn parse_mountinfo(raw: &str) -> Vec<MountInfoEntry> {
    let mut entries = Vec::new();
    for line in raw.lines() {
        let Some((lhs, rhs)) = line.split_once(" - ") else {
            continue;
        };
        let lhs_fields: Vec<&str> = lhs.split_whitespace().collect();
        let rhs_fields: Vec<&str> = rhs.split_whitespace().collect();
        if lhs_fields.len() < 5 || rhs_fields.len() < 2 {
            continue;
        }
        let root = unescape_mount_path(lhs_fields[3]);
        let mount_point = unescape_mount_path(lhs_fields[4]);
        let fstype = rhs_fields[0].to_string();
        let mount_source = rhs_fields[1].to_string();
        let super_options = rhs_fields.get(2).copied().unwrap_or_default().to_string();
        entries.push(MountInfoEntry {
            mount_point,
            root,
            fstype,
            mount_source,
            super_options,
        });
    }
    entries
}

fn unescape_mount_path(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Classify OS-level snapshot support honestly (preventing split-`/boot` kernel/module desync!).
pub fn classify_snapshot_support(
    is_ostree: bool,
    mountinfo_raw: &str,
    has_snapper_root: bool,
    has_grub_btrfs: bool,
) -> SystemSnapshotSupport {
    if is_ostree {
        return SystemSnapshotSupport::NativeAtomicDeployments;
    }

    let entries = parse_mountinfo(mountinfo_raw);
    // Use the last matching entry for each mountpoint (overlays/stacking order).
    let root_entry = entries.iter().rfind(|e| e.mount_point == "/");
    let boot_entry = entries.iter().rfind(|e| e.mount_point == "/boot");

    let Some(root) = root_entry else {
        return SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: "unknown".to_string(),
        };
    };

    if root.fstype != "btrfs" {
        return SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: root.fstype.clone(),
        };
    }

    if let Some(boot) = boot_entry {
        let same_subvol = boot.fstype == "btrfs"
            && boot.mount_source == root.mount_source
            && boot.root == root.root;
        if !same_subvol {
            return SystemSnapshotSupport::UnsafeSplitBoot {
                root_fstype: root.fstype.clone(),
                boot_fstype: boot.fstype.clone(),
                reason: format!(
                    "Root filesystem is {} (subvol {}) but /boot is mounted separately as {} ({}); rolling back / without /boot desynchronizes kernels from /usr/lib/modules.",
                    root.fstype, root.root, boot.fstype, boot.mount_source
                ),
            };
        }
    }

    if has_snapper_root {
        SystemSnapshotSupport::VerifiedUnifiedBtrfs {
            snapper_config: "root".to_string(),
            has_grub_btrfs,
        }
    } else {
        SystemSnapshotSupport::UnsupportedFilesystem {
            root_fstype: "btrfs (no snapper root config)".to_string(),
        }
    }
}

async fn query_system_dbus_services() -> HashSet<String> {
    let mut names = HashSet::new();

    if let Ok(conn) = zbus::Connection::system().await
        && let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await
    {
        if let Ok(activatable) = proxy.list_activatable_names().await {
            for n in activatable {
                names.insert(n.as_str().to_string());
            }
        }
        if let Ok(active) = proxy.list_names().await {
            for n in active {
                names.insert(n.as_str().to_string());
            }
        }
    }

    // Fallback scan of system D-Bus service files when bus query is unavailable or restricted.
    if names.is_empty()
        && let Ok(rd) = std::fs::read_dir("/usr/share/dbus-1/system-services")
    {
        for entry in rd.flatten() {
            if let Some(fname) = entry.file_name().to_str()
                && let Some(svc) = fname.strip_suffix(".service")
            {
                names.insert(svc.to_string());
            }
        }
    }

    names
}

fn has_dbus_service(names: &HashSet<String>, bus_name: &str) -> bool {
    if names.contains(bus_name) {
        return true;
    }
    Path::new("/usr/share/dbus-1/system-services")
        .join(format!("{bus_name}.service"))
        .is_file()
}

async fn probe_bootc_has_booted_image() -> bool {
    let output = tokio::process::Command::new("/usr/bin/bootc")
        .args(["status", "--format=json"])
        .output()
        .await;
    let Ok(out) = output else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return false;
    };
    val.pointer("/status/booted/image")
        .is_some_and(|v| !v.is_null())
}

pub(crate) fn command_exists(bin: &str) -> bool {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return true;
            }
        }
    }
    for fallback in ["/usr/bin", "/usr/sbin", "/bin"] {
        if Path::new(fallback).join(bin).is_file() {
            return true;
        }
    }
    false
}

fn user_local_bin_exists(bin: &str) -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    Path::new(&home).join(".local/bin").join(bin).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fedora_split_boot_mountinfo() {
        let sample = "\
46 1 0:38 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,subvol=/root
63 46 0:38 /home /home rw,relatime shared:164 - btrfs /dev/nvme0n1p3 rw,subvol=/home
73 46 259:2 / /boot rw,relatime shared:169 - ext4 /dev/nvme0n1p2 rw,stripe=16
";
        let support = classify_snapshot_support(false, sample, true, true);
        match support {
            SystemSnapshotSupport::UnsafeSplitBoot {
                root_fstype,
                boot_fstype,
                ..
            } => {
                assert_eq!(root_fstype, "btrfs");
                assert_eq!(boot_fstype, "ext4");
            }
            other => panic!("expected UnsafeSplitBoot, got {other:?}"),
        }
    }

    #[test]
    fn classifies_unified_btrfs_and_atomic() {
        let unified = "\
46 1 0:38 /@ / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@
";
        let s = classify_snapshot_support(false, unified, true, true);
        assert!(matches!(
            s,
            SystemSnapshotSupport::VerifiedUnifiedBtrfs {
                has_grub_btrfs: true,
                ..
            }
        ));

        let atomic = classify_snapshot_support(true, unified, false, false);
        assert!(matches!(
            atomic,
            SystemSnapshotSupport::NativeAtomicDeployments
        ));
    }

    #[test]
    fn classifies_host_modes_deterministically() {
        let f45 = parse_os_release("ID=fedora\nVERSION_ID=45\nVARIANT_ID=workstation\n");
        assert_eq!(
            classify_host_mode(false, &f45, false, false, false),
            HostMode::MutableFedora
        );

        let bazzite = parse_os_release("ID=bazzite\nIMAGE_ID=bazzite-deck\n");
        assert_eq!(
            classify_host_mode(true, &bazzite, true, true, true),
            HostMode::UniversalBlue
        );

        let silverblue = parse_os_release("ID=fedora\nVARIANT_ID=silverblue\n");
        assert_eq!(
            classify_host_mode(true, &silverblue, true, false, true),
            HostMode::AtomicRpmOstree
        );
        assert_eq!(
            classify_host_mode(true, &silverblue, true, true, true),
            HostMode::AtomicBootc
        );
    }
}
