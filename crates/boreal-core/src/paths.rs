// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Canonical XDG storage paths & D-Bus constants for Boreal.
//! Reconciled across all crates and verified against Fedora Linux 45.

use directories::BaseDirs;
use std::path::PathBuf;

pub const APP_ID: &str = "dev.boreal.Store";
pub const SESSION_BUS_NAME: &str = "dev.boreal.Store1";
pub const SESSION_BUS_PATH: &str = "/dev/boreal/Store1";
pub const HELPER_BUS_NAME: &str = "dev.boreal.Helper1";
pub const HELPER_BUS_PATH: &str = "/dev/boreal/Helper1";

/// Fedora 45 verified system paths.
pub const OSTREE_BOOTED_MARKER: &str = "/run/ostree-booted";
pub const SYSTEM_UPDATE_SYMLINK: &str = "/system-update";
pub const FEDORA_GPG_DIR: &str = "/usr/share/pki/rpm-gpg";
pub const LOCAL_GPG_DIR: &str = "/etc/pki/rpm-gpg";
pub const DNF5_REPOS_DIRS: &[&str] = &[
    "/usr/share/dnf5/repos.d",
    "/etc/distro.repos.d",
    "/etc/yum.repos.d",
];
pub const DNF5_REPOS_OVERRIDE: &str = "/etc/dnf/repos.override.d/99-config_manager.repo";
pub const DNF5_LOCK_PATHS: &[&str] = &[
    "/run/dnf/rpmtransaction.lock",
    "/var/lib/dnf/system-repo.lock",
    "/usr/lib/sysimage/rpm/.rpm.lock",
];
pub const RPMDB_DIR: &str = "/usr/lib/sysimage/rpm";
pub const DNF5_HISTORY_DIR: &str = "/usr/lib/sysimage/libdnf5";
pub const SWCATALOG_XML_DIRS: &[&str] = &[
    "/usr/share/swcatalog/xml",
    "/var/cache/swcatalog/xml",
    "/usr/share/app-info/xmls",
];
pub const SWCATALOG_ICONS_DIRS: &[&str] =
    &["/usr/share/swcatalog/icons", "/var/cache/swcatalog/icons"];
pub const HELPER_RPM_STAGE_DIR: &str = "/var/cache/boreal-helper/rpms";

#[derive(Debug, Clone)]
pub struct BorealPaths {
    pub cache_dir: PathBuf,
    pub state_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl BorealPaths {
    pub fn resolve() -> Self {
        if let Some(base) = BaseDirs::new() {
            let cache_dir = base.cache_dir().join("boreal");
            let state_dir = base
                .state_dir()
                .map(|p| p.join("boreal"))
                .unwrap_or_else(|| base.data_local_dir().join("boreal/state"));
            let data_dir = base.data_local_dir().join("boreal");
            let config_dir = base.config_dir().join("boreal");
            Self {
                cache_dir,
                state_dir,
                data_dir,
                config_dir,
            }
        } else {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp"));
            Self {
                cache_dir: home.join(".cache/boreal"),
                state_dir: home.join(".local/state/boreal"),
                data_dir: home.join(".local/share/boreal"),
                config_dir: home.join(".config/boreal"),
            }
        }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            cache_dir: root.join("cache"),
            state_dir: root.join("state"),
            data_dir: root.join("data"),
            config_dir: root.join("config"),
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for d in [
            &self.cache_dir,
            &self.state_dir,
            &self.data_dir,
            &self.config_dir,
            &self.media_cache_dir(),
            &self.snapshots_dir(),
            &self.migrations_dir(),
            &self.appimages_dir(),
        ] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }

    pub fn catalog_current(&self) -> PathBuf {
        self.cache_dir.join("catalog.current")
    }

    pub fn catalog_gen(&self, gen_num: u64) -> PathBuf {
        self.cache_dir.join(format!("catalog.g{gen_num}.db"))
    }

    pub fn catalog_use_lock(&self, gen_num: u64) -> PathBuf {
        self.cache_dir.join(format!("catalog.g{gen_num}.use"))
    }

    pub fn sync_lock(&self) -> PathBuf {
        self.cache_dir.join("sync.lock")
    }

    pub fn state_db(&self) -> PathBuf {
        self.state_dir.join("state.db")
    }

    pub fn media_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("media")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("snapshots")
    }

    pub fn migrations_dir(&self) -> PathBuf {
        self.data_dir.join("migrations")
    }

    pub fn appimages_dir(&self) -> PathBuf {
        self.data_dir.join("appimages")
    }
}
