// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Reconciled Two-Lane Update Classifier (`TwoLaneClassifier`).
//!
//! Hard Fedora 45 invariant (`dnf5#2997`):
//! - NEVER splits pending RPM updates across concurrent Lane 1 + Lane 2 `dnf5` transactions!
//! - Checks `Offline.get_status().pending` invalidation guard so live RPM operations never
//!   silently invalidate an already-staged offline transaction.
//! - Combines `/usr/share/dnf5/suggest-reboot.d/` drop-ins with a built-in core-OS and
//!   active-shared-library classifier.

use crate::traits::{TwoLanePlan, UpdateItem};
use boreal_core::{SourceKind, UpdateLane};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const DNF5_SUGGEST_REBOOT_DIR: &str = "/usr/share/dnf5/suggest-reboot.d";

/// Built-in core-OS / compositor / driver package prefixes requiring offline reboot.
pub const CORE_OS_REBOOT_PREFIXES: &[&str] = &[
    "kernel",
    "glibc",
    "systemd",
    "dbus",
    "polkit",
    "selinux-policy",
    "dracut",
    "grub2",
    "shim",
    "linux-firmware",
    "mesa",
    "nvidia",
    "akmod",
    "kmod-",
    "libwayland",
    "mutter",
    "kwin",
    "cosmic-comp",
    "pipewire",
    "xdg-desktop-portal",
    "openssl-libs",
    "gnutls",
    "nss",
    "pam",
    "gdm",
    "sddm",
];

/// Reconciled Two-Lane Update Classifier.
#[derive(Debug, Clone)]
pub struct TwoLaneClassifier {
    suggest_reboot_dirs: Vec<PathBuf>,
}

impl Default for TwoLaneClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl TwoLaneClassifier {
    pub fn new() -> Self {
        Self {
            suggest_reboot_dirs: vec![PathBuf::from(DNF5_SUGGEST_REBOOT_DIR)],
        }
    }

    pub fn with_suggest_reboot_dirs(dirs: Vec<PathBuf>) -> Self {
        Self {
            suggest_reboot_dirs: dirs,
        }
    }

    /// Load configured package/prefix patterns from `/usr/share/dnf5/suggest-reboot.d/`.
    pub fn load_suggest_reboot_patterns(&self) -> Vec<String> {
        let mut patterns = BTreeSet::new();
        for dir in &self.suggest_reboot_dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                if let Ok(content) = std::fs::read_to_string(&p) {
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty()
                            || trimmed.starts_with('#')
                            || trimmed.starts_with('[')
                        {
                            continue;
                        }
                        if let Some((_, val)) = trimmed.split_once('=') {
                            for tok in val.split([',', ' ', ';']).map(str::trim) {
                                if !tok.is_empty() {
                                    patterns.insert(tok.to_string());
                                }
                            }
                        } else {
                            patterns.insert(trimmed.to_string());
                        }
                    }
                }
            }
        }
        patterns.into_iter().collect()
    }

    /// Partition pending updates across Lane 1 (Ready Now — Zero Reboot) and Lane 2
    /// (System, Drivers & Firmware — Applies on Next Restart).
    ///
    /// Guarantees ALL pending RPMs move together as ONE atomic batch (never split!).
    pub fn classify(
        &self,
        items: &[UpdateItem],
        staged_offline_pending: bool,
        tpm2_luks_host: bool,
    ) -> TwoLanePlan {
        let extra_patterns = self.load_suggest_reboot_patterns();

        let mut lane1_live = Vec::new();
        let mut lane2_offline_reboot = Vec::new();
        let mut rpm_batch = Vec::new();
        let mut has_uefi_capsule = false;

        for item in items {
            match item.source_kind {
                SourceKind::Rpm => rpm_batch.push(item.clone()),
                SourceKind::Flatpak
                | SourceKind::AppImage
                | SourceKind::Homebrew
                | SourceKind::Distrobox => {
                    if item.requires_reboot_hint {
                        lane2_offline_reboot.push(item.clone());
                    } else {
                        lane1_live.push(item.clone());
                    }
                }
                SourceKind::Bootc | SourceKind::RpmOstree => {
                    lane2_offline_reboot.push(item.clone());
                }
            }
        }

        // Check firmware items represented via canonical_id/origin `fwupd` as well:
        for item in &lane2_offline_reboot {
            if item.origin.eq_ignore_ascii_case("fwupd") || item.canonical_id.starts_with("fwupd:")
            {
                has_uefi_capsule = true;
            }
        }

        let mut rpm_reboot_reasons = Vec::new();
        let mut invalidation_warning = None;

        if staged_offline_pending {
            rpm_reboot_reasons.push(
                "An offline dnf5 transaction is already staged (`Offline.get_status().pending == true`)."
                    .to_string(),
            );
            invalidation_warning = Some(
                "A dnf5 offline transaction is already staged. Executing any live RPM install or upgrade will invalidate the staged offline update (`dnf5#2997`); all RPM updates must remain in Lane 2 until reboot or explicit re-stage."
                    .to_string(),
            );
        }

        for rpm in &rpm_batch {
            if let Some(reason) = rpm_requires_reboot_reason(rpm, &extra_patterns) {
                rpm_reboot_reasons.push(format!("{}: {}", rpm.pkg_name, reason));
            }
        }

        let rpm_lane = if rpm_batch.is_empty() {
            None
        } else if staged_offline_pending || !rpm_reboot_reasons.is_empty() {
            // Atomic whole-batch rule: ALL pending RPMs go to Lane 2 together!
            lane2_offline_reboot.extend(rpm_batch);
            Some(UpdateLane::Lane2OfflineReboot)
        } else {
            // Whole-batch live RPM fast path: ZERO core-OS, ZERO active shared libs, NO staged offline tx.
            lane1_live.extend(rpm_batch);
            Some(UpdateLane::Lane1Live)
        };

        TwoLanePlan {
            lane1_live,
            lane2_offline_reboot,
            rpm_lane,
            rpm_reboot_reasons,
            staged_offline_pending,
            invalidation_warning,
            has_uefi_capsule,
            tpm2_luks_advisory: has_uefi_capsule && tpm2_luks_host,
        }
    }

    /// Classify firmware updates directly alongside package updates.
    pub fn classify_with_firmware(
        &self,
        items: &[UpdateItem],
        fw_updates: &[crate::traits::FirmwareUpdate],
        staged_offline_pending: bool,
        tpm2_luks_host: bool,
    ) -> TwoLanePlan {
        let mut plan = self.classify(items, staged_offline_pending, tpm2_luks_host);
        for fw in fw_updates {
            let item = UpdateItem {
                canonical_id: format!("fwupd:{}", fw.device_id),
                pkg_name: fw.device_name.clone(),
                arch: std::env::consts::ARCH.to_string(),
                source_kind: SourceKind::RpmOstree, // placeholder only if reboot, overridden below
                origin: "fwupd".to_string(),
                scope: boreal_core::InstallScope::System,
                installed_evr: None,
                available_evr: fw.version.clone(),
                download_bytes: fw.size_bytes,
                install_bytes: fw.size_bytes,
                is_security: fw.urgency >= 3,
                advisory_ids: Vec::new(),
                requires_reboot_hint: fw.needs_reboot || fw.is_uefi_capsule,
                provides_shared_libs: false,
                summary: fw.summary.clone(),
                categories: Vec::new(),
            };
            if fw.needs_reboot || fw.is_uefi_capsule {
                if fw.is_uefi_capsule {
                    plan.has_uefi_capsule = true;
                }
                plan.lane2_offline_reboot.push(item);
            } else {
                // Live-flashable USB/peripheral firmware goes to Lane 1!
                let mut live_item = item;
                live_item.source_kind = SourceKind::AppImage;
                plan.lane1_live.push(live_item);
            }
        }
        plan.tpm2_luks_advisory = plan.has_uefi_capsule && tpm2_luks_host;
        plan
    }
}

/// Evaluate whether a single RPM update forces the whole RPM batch into Lane 2.
pub fn rpm_requires_reboot_reason(item: &UpdateItem, extra_patterns: &[String]) -> Option<String> {
    if item.requires_reboot_hint {
        return Some("explicit reboot hint".to_string());
    }

    let name = item.pkg_name.to_ascii_lowercase();
    for prefix in CORE_OS_REBOOT_PREFIXES {
        if name == *prefix
            || name.starts_with(&format!("{prefix}-"))
            || (*prefix == "kmod-" && name.starts_with("kmod-"))
            || (*prefix == "kernel" && name.starts_with("kernel"))
        {
            return Some(format!("core OS/driver component ({prefix})"));
        }
    }

    for pat in extra_patterns {
        let p = pat.to_ascii_lowercase();
        if let Some(stem) = p.strip_suffix('*') {
            if name.starts_with(stem) {
                return Some(format!("matched suggest-reboot.d ({pat})"));
            }
        } else if name == p {
            return Some(format!("matched suggest-reboot.d ({pat})"));
        }
    }

    if item.provides_shared_libs || name.ends_with("-libs") {
        return Some("provides shared libraries used by active sessions/services".to_string());
    }

    None
}

/// Helper checking whether a directory contains any non-empty `suggest-reboot.d` rules.
pub fn has_custom_suggest_reboot_rules(dir: &Path) -> bool {
    let classifier = TwoLaneClassifier::with_suggest_reboot_dirs(vec![dir.to_path_buf()]);
    !classifier.load_suggest_reboot_patterns().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_core::InstallScope;
    use tempfile::TempDir;

    fn sample_item(name: &str, kind: SourceKind, shared_libs: bool) -> UpdateItem {
        UpdateItem {
            canonical_id: name.to_string(),
            pkg_name: name.to_string(),
            arch: "x86_64".to_string(),
            source_kind: kind,
            origin: "updates".to_string(),
            scope: InstallScope::System,
            installed_evr: Some("1.0-1".to_string()),
            available_evr: "1.1-1".to_string(),
            download_bytes: 1024,
            install_bytes: 2048,
            is_security: false,
            advisory_ids: Vec::new(),
            requires_reboot_hint: false,
            provides_shared_libs: shared_libs,
            summary: String::new(),
            categories: Vec::new(),
        }
    }

    #[test]
    fn never_splits_rpm_batch_when_any_core_package_present() {
        let classifier = TwoLaneClassifier::new();
        let items = vec![
            sample_item("ripgrep", SourceKind::Rpm, false),
            sample_item("kernel-core", SourceKind::Rpm, false),
            sample_item("org.mozilla.firefox", SourceKind::Flatpak, false),
        ];

        let plan = classifier.classify(&items, false, false);
        assert_eq!(plan.rpm_lane, Some(UpdateLane::Lane2OfflineReboot));
        // Flatpak stays in Lane 1; BOTH ripgrep AND kernel-core move atomically to Lane 2!
        assert_eq!(plan.lane1_live.len(), 1);
        assert_eq!(plan.lane1_live[0].pkg_name, "org.mozilla.firefox");
        assert_eq!(plan.lane2_offline_reboot.len(), 2);
        assert!(
            plan.lane2_offline_reboot
                .iter()
                .any(|i| i.pkg_name == "ripgrep")
        );
        assert!(
            plan.lane2_offline_reboot
                .iter()
                .any(|i| i.pkg_name == "kernel-core")
        );
    }

    #[test]
    fn allows_whole_batch_live_rpm_only_when_clean_and_no_offline_staged() {
        let classifier = TwoLaneClassifier::new();
        let items = vec![
            sample_item("ripgrep", SourceKind::Rpm, false),
            sample_item("fd-find", SourceKind::Rpm, false),
        ];

        let live = classifier.classify(&items, false, false);
        assert_eq!(live.rpm_lane, Some(UpdateLane::Lane1Live));
        assert_eq!(live.lane1_live.len(), 2);
        assert!(live.lane2_offline_reboot.is_empty());

        // If offline transaction is already pending, guard forces Lane 2 + warning!
        let guarded = classifier.classify(&items, true, false);
        assert_eq!(guarded.rpm_lane, Some(UpdateLane::Lane2OfflineReboot));
        assert!(guarded.invalidation_warning.is_some());
        assert!(guarded.lane1_live.is_empty());
        assert_eq!(guarded.lane2_offline_reboot.len(), 2);
    }

    #[test]
    fn respects_suggest_reboot_d_drop_in_rules() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("50-custom.conf"), "my-display-daemon*\n").unwrap();
        let classifier =
            TwoLaneClassifier::with_suggest_reboot_dirs(vec![tmp.path().to_path_buf()]);

        let items = vec![sample_item(
            "my-display-daemon-core",
            SourceKind::Rpm,
            false,
        )];
        let plan = classifier.classify(&items, false, false);
        assert_eq!(plan.rpm_lane, Some(UpdateLane::Lane2OfflineReboot));
        assert!(plan.rpm_reboot_reasons[0].contains("suggest-reboot.d"));
    }
}
