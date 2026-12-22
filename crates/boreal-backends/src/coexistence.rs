// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Reconciled Coexistence Manager (`CoexistenceManager`) for GNOME Software 51 & KDE Discover 6.8.
//!
//! Strictly user-scoped (zero `/etc` mutation), opt-in, and 1-click reversible (storing original
//! values in a pluggable `CoexistenceBackupStore` compatible with `state.db::coexistence_backup`).
//! Also inspects `/system-update` via `readlink` so Boreal never blindly overwrites PackageKit.

use anyhow::{Context, Result};
use boreal_core::paths::SYSTEM_UPDATE_SYMLINK;
use ini::Ini;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What `/system-update` currently points to on disk (via `readlink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemUpdateTarget {
    None,
    Dnf5Offline { target: PathBuf },
    PackageKitPrepared { target: PathBuf },
    Other { target: PathBuf },
}

/// Complete read-only coexistence snapshot across GNOME, KDE, and `/system-update`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoexistenceStatus {
    pub system_update_symlink: SystemUpdateTarget,
    pub packagekit_collision_risk: bool,
    pub gnome_software_unit_installed: bool,
    pub gnome_software_user_masked: bool,
    pub gnome_search_provider_disabled: bool,
    pub gnome_disabled_search_providers: Vec<String>,
    pub kde_discover_notifier_installed: bool,
    pub kde_discover_notifier_hidden: bool,
    pub kde_krunner_appstream_disabled: bool,
}

/// Backup entry matching `state.db::coexistence_backup (key, orig_value, saved_at)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoexistenceBackupEntry {
    pub key: String,
    pub orig_value: String,
    pub saved_at: i64,
}

/// Storage abstraction backed by `StateDb` in `boreald` or in-memory/JSON in tests.
pub trait CoexistenceBackupStore {
    fn get_backup(&self, key: &str) -> Result<Option<CoexistenceBackupEntry>>;
    fn set_backup(&mut self, key: &str, orig_value: &str) -> Result<()>;
    fn delete_backup(&mut self, key: &str) -> Result<()>;
}

/// Simple in-memory backup store for standalone usage and unit tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryBackupStore {
    entries: BTreeMap<String, CoexistenceBackupEntry>,
}

impl CoexistenceBackupStore for InMemoryBackupStore {
    fn get_backup(&self, key: &str) -> Result<Option<CoexistenceBackupEntry>> {
        Ok(self.entries.get(key).cloned())
    }

    fn set_backup(&mut self, key: &str, orig_value: &str) -> Result<()> {
        self.entries.insert(
            key.to_string(),
            CoexistenceBackupEntry {
                key: key.to_string(),
                orig_value: orig_value.to_string(),
                saved_at: jiff::Timestamp::now().as_second(),
            },
        );
        Ok(())
    }

    fn delete_backup(&mut self, key: &str) -> Result<()> {
        self.entries.remove(key);
        Ok(())
    }
}

/// Configurable user/system paths for `CoexistenceManager` (enables deterministic `TempDir` tests).
#[derive(Debug, Clone)]
pub struct CoexistencePaths {
    pub system_update_link: PathBuf,
    pub systemd_user_system_unit: PathBuf,
    pub systemd_user_config_dir: PathBuf,
    pub system_autostart_dir: PathBuf,
    pub user_autostart_dir: PathBuf,
    pub user_krunnerrc: PathBuf,
}

impl CoexistencePaths {
    pub fn resolve() -> Self {
        let config_dir = directories::BaseDirs::new()
            .map(|b| b.config_dir().to_path_buf())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join(".config"))
                    .unwrap_or_else(|| PathBuf::from("/tmp/.config"))
            });
        Self {
            system_update_link: PathBuf::from(SYSTEM_UPDATE_SYMLINK),
            systemd_user_system_unit: PathBuf::from("/usr/lib/systemd/user/gnome-software.service"),
            systemd_user_config_dir: config_dir.join("systemd/user"),
            system_autostart_dir: PathBuf::from("/etc/xdg/autostart"),
            user_autostart_dir: config_dir.join("autostart"),
            user_krunnerrc: config_dir.join("krunnerrc"),
        }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            system_update_link: root.join("system-update"),
            systemd_user_system_unit: root.join("usr_lib_systemd_user/gnome-software.service"),
            systemd_user_config_dir: root.join("config/systemd/user"),
            system_autostart_dir: root.join("etc_xdg_autostart"),
            user_autostart_dir: root.join("config/autostart"),
            user_krunnerrc: root.join("config/krunnerrc"),
        }
    }
}

/// Coexistence inspector and strictly user-scoped reversible handoff manager.
pub struct CoexistenceManager {
    paths: CoexistencePaths,
    use_live_gsettings: bool,
}

impl Default for CoexistenceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CoexistenceManager {
    pub fn new() -> Self {
        Self {
            paths: CoexistencePaths::resolve(),
            use_live_gsettings: true,
        }
    }

    pub fn with_paths(paths: CoexistencePaths, use_live_gsettings: bool) -> Self {
        Self {
            paths,
            use_live_gsettings,
        }
    }

    /// Inspect `/system-update`, GNOME Software 51 user unit + search providers, and KDE Discover
    /// notifier + `krunner_appstream` strictly read-only.
    pub fn inspect(&self) -> CoexistenceStatus {
        let system_update_symlink = inspect_system_update_symlink(&self.paths.system_update_link);
        let packagekit_collision_risk = matches!(
            system_update_symlink,
            SystemUpdateTarget::PackageKitPrepared { .. }
        );

        let gnome_software_unit_installed = self.paths.systemd_user_system_unit.is_file();
        let user_mask_link = self
            .paths
            .systemd_user_config_dir
            .join("gnome-software.service");
        let gnome_software_user_masked = std::fs::read_link(&user_mask_link)
            .map(|t| t == Path::new("/dev/null"))
            .unwrap_or(false);

        let gnome_disabled_search_providers = if self.use_live_gsettings {
            read_gsettings_disabled_search_providers()
        } else {
            Vec::new()
        };
        let gnome_search_provider_disabled = gnome_disabled_search_providers
            .iter()
            .any(|s| s == "org.gnome.Software.desktop");

        let kde_discover_notifier_installed = self
            .paths
            .system_autostart_dir
            .join("org.kde.discover.notifier.desktop")
            .is_file();
        let user_discover_desktop = self
            .paths
            .user_autostart_dir
            .join("org.kde.discover.notifier.desktop");
        let kde_discover_notifier_hidden = is_desktop_file_hidden(&user_discover_desktop);

        let kde_krunner_appstream_disabled =
            is_krunner_appstream_disabled(&self.paths.user_krunnerrc);

        CoexistenceStatus {
            system_update_symlink,
            packagekit_collision_risk,
            gnome_software_unit_installed,
            gnome_software_user_masked,
            gnome_search_provider_disabled,
            gnome_disabled_search_providers,
            kde_discover_notifier_installed,
            kde_discover_notifier_hidden,
            kde_krunner_appstream_disabled,
        }
    }

    /// Opt-in, strictly user-scoped GNOME Software 51 handoff (saves original values for 1-click restore).
    pub fn handoff_gnome(&self, backup: &mut dyn CoexistenceBackupStore) -> Result<()> {
        // 1. User-scoped mask of `gnome-software.service` (`~/.config/systemd/user/gnome-software.service -> /dev/null`)
        std::fs::create_dir_all(&self.paths.systemd_user_config_dir)?;
        let unit_link = self
            .paths
            .systemd_user_config_dir
            .join("gnome-software.service");
        if backup.get_backup("gnome.systemd_unit_prev")?.is_none() {
            let prev = match std::fs::read_link(&unit_link) {
                Ok(t) => t.display().to_string(),
                Err(_) => "absent".to_string(),
            };
            backup.set_backup("gnome.systemd_unit_prev", &prev)?;
        }
        if unit_link.exists() || std::fs::symlink_metadata(&unit_link).is_ok() {
            std::fs::remove_file(&unit_link)?;
        }
        std::os::unix::fs::symlink("/dev/null", &unit_link)?;

        if self.use_live_gsettings {
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "stop", "gnome-software.service"])
                .status();

            // 2. Append 'org.gnome.Software.desktop' to search-providers disabled list
            let cur = read_gsettings_disabled_search_providers();
            if backup
                .get_backup("gnome.search_providers_disabled")?
                .is_none()
            {
                backup.set_backup(
                    "gnome.search_providers_disabled",
                    &serde_json::to_string(&cur)?,
                )?;
            }
            let mut next = cur;
            if !next.iter().any(|s| s == "org.gnome.Software.desktop") {
                next.push("org.gnome.Software.desktop".to_string());
            }
            write_gsettings_disabled_search_providers(&next)?;

            // 3. Disable background auto-download notifications
            let _ = std::process::Command::new("gsettings")
                .args(["set", "org.gnome.software", "download-updates", "false"])
                .status();
            let _ = std::process::Command::new("gsettings")
                .args([
                    "set",
                    "org.gnome.software",
                    "download-updates-notify",
                    "false",
                ])
                .status();
        }
        Ok(())
    }

    /// 1-click reversible restore of GNOME Software 51 user state.
    pub fn restore_gnome(&self, backup: &mut dyn CoexistenceBackupStore) -> Result<()> {
        let unit_link = self
            .paths
            .systemd_user_config_dir
            .join("gnome-software.service");
        if let Some(prev) = backup.get_backup("gnome.systemd_unit_prev")? {
            if std::fs::symlink_metadata(&unit_link).is_ok() {
                std::fs::remove_file(&unit_link)?;
            }
            if prev.orig_value != "absent" && !prev.orig_value.is_empty() {
                std::os::unix::fs::symlink(&prev.orig_value, &unit_link)?;
            }
            backup.delete_backup("gnome.systemd_unit_prev")?;
        } else if std::fs::read_link(&unit_link)
            .map(|t| t == Path::new("/dev/null"))
            .unwrap_or(false)
        {
            std::fs::remove_file(&unit_link)?;
        }

        if self.use_live_gsettings {
            let _ = std::process::Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status();
            if let Some(saved) = backup.get_backup("gnome.search_providers_disabled")? {
                let prev_list: Vec<String> =
                    serde_json::from_str(&saved.orig_value).unwrap_or_default();
                write_gsettings_disabled_search_providers(&prev_list)?;
                backup.delete_backup("gnome.search_providers_disabled")?;
            }
            let _ = std::process::Command::new("gsettings")
                .args(["reset", "org.gnome.software", "download-updates"])
                .status();
            let _ = std::process::Command::new("gsettings")
                .args(["reset", "org.gnome.software", "download-updates-notify"])
                .status();
        }
        Ok(())
    }

    /// Opt-in, strictly user-scoped KDE Discover 6.8 + KRunner AppStream handoff.
    pub fn handoff_kde(&self, backup: &mut dyn CoexistenceBackupStore) -> Result<()> {
        // 1. Hide user autostart `~/.config/autostart/org.kde.discover.notifier.desktop`
        std::fs::create_dir_all(&self.paths.user_autostart_dir)?;
        let notifier_path = self
            .paths
            .user_autostart_dir
            .join("org.kde.discover.notifier.desktop");
        if backup.get_backup("kde.discover_notifier_prev")?.is_none() {
            let prev = std::fs::read_to_string(&notifier_path).unwrap_or_else(|_| "absent".into());
            backup.set_backup("kde.discover_notifier_prev", &prev)?;
        }
        std::fs::write(
            &notifier_path,
            "[Desktop Entry]\nType=Application\nName=Discover\nHidden=true\n",
        )?;

        // 2. Disable `krunner_appstream` in `~/.config/krunnerrc`
        if let Some(parent) = self.paths.user_krunnerrc.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if backup.get_backup("kde.krunnerrc_appstream_prev")?.is_none() {
            let prev = read_krunner_appstream_value(&self.paths.user_krunnerrc)
                .unwrap_or_else(|| "absent".to_string());
            backup.set_backup("kde.krunnerrc_appstream_prev", &prev)?;
        }
        let mut ini = if self.paths.user_krunnerrc.is_file() {
            Ini::load_from_file(&self.paths.user_krunnerrc).unwrap_or_else(|_| Ini::new())
        } else {
            Ini::new()
        };
        ini.with_section(Some("Plugins"))
            .set("krunner_appstreamEnabled", "false");
        ini.write_to_file(&self.paths.user_krunnerrc)
            .with_context(|| format!("failed to write {}", self.paths.user_krunnerrc.display()))?;

        Ok(())
    }

    /// 1-click reversible restore of KDE Discover notifier & KRunner AppStream plugin.
    pub fn restore_kde(&self, backup: &mut dyn CoexistenceBackupStore) -> Result<()> {
        let notifier_path = self
            .paths
            .user_autostart_dir
            .join("org.kde.discover.notifier.desktop");
        if let Some(prev) = backup.get_backup("kde.discover_notifier_prev")? {
            if prev.orig_value == "absent" {
                let _ = std::fs::remove_file(&notifier_path);
            } else {
                std::fs::write(&notifier_path, prev.orig_value)?;
            }
            backup.delete_backup("kde.discover_notifier_prev")?;
        }

        if let Some(prev) = backup.get_backup("kde.krunnerrc_appstream_prev")? {
            if self.paths.user_krunnerrc.is_file() {
                let mut ini =
                    Ini::load_from_file(&self.paths.user_krunnerrc).unwrap_or_else(|_| Ini::new());
                if prev.orig_value == "absent" {
                    if let Some(sec) = ini.section_mut(Some("Plugins")) {
                        sec.remove("krunner_appstreamEnabled");
                    }
                } else {
                    ini.with_section(Some("Plugins"))
                        .set("krunner_appstreamEnabled", prev.orig_value);
                }
                ini.write_to_file(&self.paths.user_krunnerrc)?;
            }
            backup.delete_backup("kde.krunnerrc_appstream_prev")?;
        }

        Ok(())
    }
}

/// Inspect `/system-update` symlink target safely via `readlink`.
pub fn inspect_system_update_symlink(path: &Path) -> SystemUpdateTarget {
    let Ok(target) = std::fs::read_link(path) else {
        return SystemUpdateTarget::None;
    };
    let s = target.to_string_lossy();
    if s.contains("PackageKit") || s.contains("prepared-update") {
        SystemUpdateTarget::PackageKitPrepared { target }
    } else if s.contains("dnf") || s.contains("libdnf5") || s.contains("system-upgrade") {
        SystemUpdateTarget::Dnf5Offline { target }
    } else {
        SystemUpdateTarget::Other { target }
    }
}

fn is_desktop_file_hidden(path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    content
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("Hidden=true"))
}

fn read_krunner_appstream_value(path: &Path) -> Option<String> {
    let ini = Ini::load_from_file(path).ok()?;
    ini.section(Some("Plugins"))
        .and_then(|s| s.get("krunner_appstreamEnabled"))
        .map(str::to_string)
}

fn is_krunner_appstream_disabled(path: &Path) -> bool {
    read_krunner_appstream_value(path)
        .map(|v| v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

fn read_gsettings_disabled_search_providers() -> Vec<String> {
    let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.search-providers", "disabled"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_gvariant_string_array(&String::from_utf8_lossy(&out.stdout))
}

fn write_gsettings_disabled_search_providers(list: &[String]) -> Result<()> {
    let formatted = if list.is_empty() {
        "@as []".to_string()
    } else {
        let inner = list
            .iter()
            .map(|s| format!("'{}'", s.replace('\'', "")))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[{inner}]")
    };
    let status = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.search-providers",
            "disabled",
            &formatted,
        ])
        .status()
        .context("failed to run gsettings set")?;
    if !status.success() {
        anyhow::bail!("gsettings set org.gnome.desktop.search-providers disabled failed");
    }
    Ok(())
}

/// Parse GVariant string array output from `gsettings get` (e.g. `@as []` or `['org.gnome.Software.desktop']`).
pub fn parse_gvariant_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_start_matches("@as").trim();
    let inner = trimmed.trim_start_matches('[').trim_end_matches(']').trim();
    if inner.is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(|part| part.trim().trim_matches('\'').trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn user_scoped_gnome_and_kde_handoff_is_fully_reversible() {
        let tmp = TempDir::new().unwrap();
        let paths = CoexistencePaths::from_root(tmp.path());
        std::fs::create_dir_all(paths.systemd_user_system_unit.parent().unwrap()).unwrap();
        std::fs::write(&paths.systemd_user_system_unit, "[Unit]\n").unwrap();
        std::fs::create_dir_all(&paths.system_autostart_dir).unwrap();
        std::fs::write(
            paths
                .system_autostart_dir
                .join("org.kde.discover.notifier.desktop"),
            "[Desktop Entry]\n",
        )
        .unwrap();

        // Simulate a PackageKit prepared update symlink
        std::os::unix::fs::symlink(
            "/var/lib/PackageKit/prepared-update",
            &paths.system_update_link,
        )
        .unwrap();

        let mgr = CoexistenceManager::with_paths(paths, false);
        let mut store = InMemoryBackupStore::default();

        let initial = mgr.inspect();
        assert!(initial.packagekit_collision_risk);
        assert!(initial.gnome_software_unit_installed);
        assert!(!initial.gnome_software_user_masked);
        assert!(initial.kde_discover_notifier_installed);
        assert!(!initial.kde_discover_notifier_hidden);
        assert!(!initial.kde_krunner_appstream_disabled);

        // Handoff both GNOME and KDE
        mgr.handoff_gnome(&mut store).unwrap();
        mgr.handoff_kde(&mut store).unwrap();
        let after = mgr.inspect();
        assert!(after.gnome_software_user_masked);
        assert!(after.kde_discover_notifier_hidden);
        assert!(after.kde_krunner_appstream_disabled);

        // Restore both cleanly
        mgr.restore_gnome(&mut store).unwrap();
        mgr.restore_kde(&mut store).unwrap();
        let restored = mgr.inspect();
        assert!(!restored.gnome_software_user_masked);
        assert!(!restored.kde_discover_notifier_hidden);
        assert!(!restored.kde_krunner_appstream_disabled);
    }

    #[test]
    fn parses_gsettings_array_variants() {
        assert!(parse_gvariant_string_array("@as []").is_empty());
        assert_eq!(
            parse_gvariant_string_array(
                "['org.gnome.Software.desktop', 'org.gnome.Nautilus.desktop']"
            ),
            vec![
                "org.gnome.Software.desktop".to_string(),
                "org.gnome.Nautilus.desktop".to_string()
            ]
        );
    }
}
