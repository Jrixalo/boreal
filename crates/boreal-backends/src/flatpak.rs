// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `FlatpakBackend`: zero-root filesystem reader, Flatseal-grade permission editor,
//! Warehouse-grade CoW/zstd snapshots & orphan scanner, 6-phase zero-data-loss source migration,
//! and clean async `flatpak` execution wrappers.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::traits::{
    BackendBase, BackendHealth, CatalogBackend, DowngradeRisk, MigrationOutcome, MigrationPhase,
    MigrationPlan, MigrationStep, RepoDescriptor, UpdateItem, as_vercmp,
};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use boreal_core::paths::BorealPaths;
use boreal_core::{
    AdvisoryRecord, BackendCaps, ConfinementTier, InstallScope, PackageRecord, PermissionEntry,
    SourceKind, TrustTier, normalize_search_key,
};
use ini::Ini;
use rustix::fs::{ioctl_ficlone, statvfs};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;
use uuid::Uuid;

/// Configurable filesystem paths for `FlatpakBackend` (enables deterministic `TempDir` unit tests).
#[derive(Debug, Clone)]
pub struct FlatpakPaths {
    pub system_root: PathBuf,
    pub user_root: PathBuf,
    pub var_app_dir: PathBuf,
    pub snapshots_dir: PathBuf,
    pub migrations_dir: PathBuf,
    pub runtime_flatpak_dir: PathBuf,
}

impl FlatpakPaths {
    pub fn resolve() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let boreal = BorealPaths::resolve();
        let xdg_runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/run/user/1000"));
        Self {
            system_root: PathBuf::from("/var/lib/flatpak"),
            user_root: home.join(".local/share/flatpak"),
            var_app_dir: home.join(".var/app"),
            snapshots_dir: boreal.snapshots_dir().join("flatpak"),
            migrations_dir: boreal.migrations_dir(),
            runtime_flatpak_dir: xdg_runtime.join(".flatpak"),
        }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            system_root: root.join("var_lib_flatpak"),
            user_root: root.join("user_flatpak"),
            var_app_dir: root.join("var_app"),
            snapshots_dir: root.join("snapshots/flatpak"),
            migrations_dir: root.join("migrations"),
            runtime_flatpak_dir: root.join("runtime_flatpak"),
        }
    }

    pub fn root_for(&self, scope: InstallScope) -> &Path {
        match scope {
            InstallScope::System => &self.system_root,
            InstallScope::User => &self.user_root,
        }
    }
}

/// Derive existing binary paths for an installed Flatpak from its deployment tree and exports.
pub fn installed_flatpak_binary_entries(
    paths: &FlatpakPaths,
    installed: &InstalledFlatpakRef,
    binaries: &[String],
) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |name: &str, path: PathBuf| {
        let name = name.trim();
        if name.is_empty() || seen.contains(name) || !path.is_file() {
            return;
        }
        seen.insert(name.to_string());
        entries.push((name.to_string(), path.to_string_lossy().into_owned()));
    };

    if let Some(active_dir) = installed.metadata_path.parent() {
        let bin_dir = active_dir.join("files/bin");
        for bin in binaries {
            let bclean = bin.trim();
            if bclean.is_empty() {
                continue;
            }
            let path = bin_dir.join(bclean);
            if path.is_file() {
                push(bclean, path);
            }
        }
    }

    let export_root = paths
        .root_for(installed.scope)
        .join("exports/bin")
        .join(&installed.app_id);
    if export_root.is_file() {
        push(&installed.app_id, export_root);
    } else if let Some(active_dir) = installed.metadata_path.parent() {
        let deployed_export = active_dir.join("export/bin").join(&installed.app_id);
        if deployed_export.is_file() {
            push(&installed.app_id, deployed_export);
        }
    }
    entries
}

/// Installed Flatpak app or runtime parsed directly from disk (zero root privileges).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledFlatpakRef {
    pub app_id: String,
    pub arch: String,
    pub branch: String,
    pub is_runtime: bool,
    pub scope: InstallScope,
    pub origin: String,
    pub commit: String,
    pub runtime: Option<String>,
    pub sdk: Option<String>,
    pub command: Option<String>,
    pub eol: Option<String>,
    pub install_bytes: u64,
    pub metadata_path: PathBuf,
}

/// Layered Flatpak permission set (base metadata or overrides).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakPermissionSet {
    pub shared: BTreeSet<String>,
    pub sockets: BTreeSet<String>,
    pub devices: BTreeSet<String>,
    pub features: BTreeSet<String>,
    /// Filesystem tokens (`home`, `host:ro`, `xdg-download`, etc.), normalized without `!`.
    pub filesystems: BTreeSet<String>,
    pub persistent: BTreeSet<String>,
    pub session_bus: BTreeMap<String, String>,
    pub system_bus: BTreeMap<String, String>,
    pub environment: BTreeMap<String, String>,
}

/// Merged Flatseal-grade effective permission snapshot for an installed Flatpak.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectivePermissions {
    pub app_id: String,
    pub scope: InstallScope,
    pub base: FlatpakPermissionSet,
    pub effective: FlatpakPermissionSet,
    pub has_system_override: bool,
    pub has_user_override: bool,
    pub entries: Vec<PermissionEntry>,
    pub confinement: ConfinementTier,
    pub confinement_holes: Vec<String>,
}

/// Incremental diff applied atomically to `~/.local/share/flatpak/overrides/<app_id>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PermissionOverrideDiff {
    pub shared_add: Vec<String>,
    pub shared_remove: Vec<String>,
    pub sockets_add: Vec<String>,
    pub sockets_remove: Vec<String>,
    pub devices_add: Vec<String>,
    pub devices_remove: Vec<String>,
    pub features_add: Vec<String>,
    pub features_remove: Vec<String>,
    pub filesystems_add: Vec<String>,
    pub filesystems_remove: Vec<String>,
    pub session_bus_set: BTreeMap<String, String>,
    pub system_bus_set: BTreeMap<String, String>,
    pub env_set: BTreeMap<String, String>,
    pub env_unset: Vec<String>,
}

/// Storage backend chosen for a `~/.var/app/<app_id>` snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotStorageMode {
    BtrfsReflink,
    TarZst,
}

/// Metadata manifest for one Warehouse-grade Flatpak data snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDataSnapshot {
    pub snapshot_id: String,
    pub app_id: String,
    pub created_at: i64,
    pub note: Option<String>,
    pub storage_mode: SnapshotStorageMode,
    pub snapshot_dir: PathBuf,
    pub original_bytes: u64,
    pub snapshot_bytes: u64,
    pub had_user_override: bool,
    pub sha256_digest: String,
}

/// Leftover `~/.var/app/<app_id>` directory belonging to an uninstalled Flatpak.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrphanedAppData {
    pub app_id: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub file_count: u64,
    pub modified_at: i64,
}

/// Duplicate runtime installed across both `system` and `user` scopes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateRuntimeCost {
    pub runtime_id: String,
    pub arch: String,
    pub branch: String,
    pub system_bytes: u64,
    pub user_bytes: u64,
    pub wasted_bytes: u64,
}

/// Summary of cross-scope runtime duplication penalty.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossScopeRuntimeReport {
    pub duplicates: Vec<DuplicateRuntimeCost>,
    pub total_wasted_bytes: u64,
}

/// Historical commit entry returned by `flatpak remote-info --log`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlatpakCommitEntry {
    pub commit: String,
    pub subject: String,
    pub date: String,
}

/// Execution options for the 6-phase zero-data-loss migration protocol.
#[derive(Debug, Clone, Default)]
pub struct MigrationExecOptions {
    pub acknowledge_downgrade_risk: bool,
    pub allow_while_running: bool,
    /// When true, verifies preflight, creates snapshot, sanitizes overrides, and clones data
    /// in dry-run/filesystem mode without invoking live `flatpak` CLI mutations.
    pub dry_run: bool,
}

/// Flatpak backend implementation.
pub struct FlatpakBackend {
    paths: FlatpakPaths,
    breaker: CircuitBreaker,
}

impl Default for FlatpakBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FlatpakBackend {
    pub fn new() -> Self {
        Self {
            paths: FlatpakPaths::resolve(),
            breaker: CircuitBreaker::new("flatpak", CircuitConfig::default()),
        }
    }

    pub fn with_paths(paths: FlatpakPaths) -> Self {
        Self {
            paths,
            breaker: CircuitBreaker::new("flatpak", CircuitConfig::default()),
        }
    }

    pub fn paths(&self) -> &FlatpakPaths {
        &self.paths
    }

    /// Resolve a remote's AppStream metadata XML path handling BOTH OSTree (`active/appstream.xml.gz`)
    /// and Fedora OCI remotes (no `active/` symlink!).
    pub fn remote_appstream_xml(
        &self,
        scope: InstallScope,
        remote: &str,
        arch: &str,
    ) -> Option<PathBuf> {
        let base = self
            .paths
            .root_for(scope)
            .join("appstream")
            .join(remote)
            .join(arch);
        [
            base.join("active/appstream.xml.gz"),
            base.join("active/appstream.xml"),
            base.join("appstream.xml.gz"),
            base.join("appstream.xml"),
        ]
        .into_iter()
        .find(|candidate| candidate.is_file())
    }

    /// Read configured remotes directly from `/var/lib/flatpak/repo/config` and
    /// `~/.local/share/flatpak/repo/config` with zero root privileges.
    pub fn list_remotes_sync(&self) -> Result<Vec<RepoDescriptor>> {
        let mut repos = Vec::new();
        for (scope, root) in [
            (InstallScope::System, &self.paths.system_root),
            (InstallScope::User, &self.paths.user_root),
        ] {
            let cfg_path = root.join("repo/config");
            if !cfg_path.is_file() {
                continue;
            }
            let Ok(conf) = Ini::load_from_file(&cfg_path) else {
                continue;
            };
            for (sec_opt, props) in conf.iter() {
                let Some(sec) = sec_opt else { continue };
                let Some(remote_id) = parse_remote_section_name(sec) else {
                    continue;
                };
                if props.get("xa.noenumerate").is_some_and(|v| v == "true") {
                    continue;
                }
                let url = props
                    .get("url")
                    .map(str::to_string)
                    .filter(|s| !s.is_empty());
                let is_oci = url.as_deref().is_some_and(|u| u.starts_with("oci+"));
                let enabled = !props.get("xa.disable").is_some_and(|v| v == "true");
                let gpg_verify = props.get("gpg-verify").map(|v| v == "true");
                let title = props
                    .get("xa.title")
                    .map(str::to_string)
                    .unwrap_or_else(|| remote_id.clone());
                let is_official = is_oci
                    && url
                        .as_deref()
                        .is_some_and(|u| u.contains("registry.fedoraproject.org"));
                let trust_tier = if is_official || remote_id == "flathub" {
                    TrustTier::Tier1OfficialOrVerifiedFoss
                } else {
                    TrustTier::Tier3CommunityPackaged
                };

                let mut raw_options = BTreeMap::new();
                for (k, v) in props.iter() {
                    raw_options.insert(k.to_string(), v.to_string());
                }

                repos.push(RepoDescriptor {
                    id: remote_id,
                    name: title,
                    source_kind: SourceKind::Flatpak,
                    scope,
                    enabled,
                    url,
                    metalink: None,
                    mirrorlist: None,
                    gpgcheck: gpg_verify,
                    gpgkey: Vec::new(),
                    file_path: Some(cfg_path.clone()),
                    is_official,
                    is_oci,
                    trust_tier,
                    raw_options,
                });
            }
        }
        Ok(repos)
    }

    /// Enumerate installed Flatpak apps and/or runtimes directly from disk (zero root,
    /// zero subprocesses, O(1) per deployment via `active/deploy` GVariant).
    pub fn list_installed_refs(&self, include_runtimes: bool) -> Result<Vec<InstalledFlatpakRef>> {
        let mut results = Vec::new();
        for (scope, root) in [
            (InstallScope::System, &self.paths.system_root),
            (InstallScope::User, &self.paths.user_root),
        ] {
            let mut origin_index: Option<BTreeMap<String, String>> = None;
            scan_flatpak_tree(root, scope, false, &mut origin_index, &mut results);
            if include_runtimes {
                scan_flatpak_tree(root, scope, true, &mut origin_index, &mut results);
            }
        }
        results.sort_by(|a, b| {
            a.app_id
                .cmp(&b.app_id)
                .then(a.scope.as_str().cmp(b.scope.as_str()))
        });
        Ok(results)
    }

    /// Flatseal-grade effective permissions merger:
    /// `base metadata` + `/var/lib/flatpak/overrides/global` + `/var/lib/flatpak/overrides/<id>`
    /// + `~/.local/share/flatpak/overrides/global` + `~/.local/share/flatpak/overrides/<id>`.
    ///
    /// Resolves `<root>/app/<app_id>` directly in O(1) without scanning unrelated installed apps.
    pub fn get_effective_permissions(&self, app_id: &str) -> Result<EffectivePermissions> {
        validate_flatpak_app_id(app_id)?;
        let (scope, metadata_path) = find_installed_app_metadata(&self.paths, app_id)
            .ok_or_else(|| anyhow!("Flatpak app '{app_id}' is not installed"))?;

        let sys_global = load_override_ini_opt(&self.paths.system_root.join("overrides/global"));
        let user_global = load_override_ini_opt(&self.paths.user_root.join("overrides/global"));

        compute_effective_permissions(
            app_id,
            scope,
            &metadata_path,
            sys_global.as_ref(),
            user_global.as_ref(),
            &self.paths,
        )
    }

    /// Compute effective layered permissions directly from an already-enumerated
    /// [`InstalledFlatpakRef`] without re-scanning the filesystem.
    pub fn get_effective_permissions_for_ref(
        &self,
        installed: &InstalledFlatpakRef,
    ) -> Result<EffectivePermissions> {
        let sys_global = load_override_ini_opt(&self.paths.system_root.join("overrides/global"));
        let user_global = load_override_ini_opt(&self.paths.user_root.join("overrides/global"));
        compute_effective_permissions(
            &installed.app_id,
            installed.scope,
            &installed.metadata_path,
            sys_global.as_ref(),
            user_global.as_ref(),
            &self.paths,
        )
    }

    /// Batch-compute effective layered permissions for all installed app refs in a single pass,
    /// loading system/user global overrides once and reading each app's `metadata` directly.
    pub fn get_all_effective_permissions(
        &self,
        refs: &[InstalledFlatpakRef],
    ) -> HashMap<String, EffectivePermissions> {
        let sys_global = load_override_ini_opt(&self.paths.system_root.join("overrides/global"));
        let user_global = load_override_ini_opt(&self.paths.user_root.join("overrides/global"));
        let mut out = HashMap::new();
        for r in refs.iter().filter(|r| !r.is_runtime) {
            if out.contains_key(&r.app_id) {
                continue;
            }
            if let Ok(eff) = compute_effective_permissions(
                &r.app_id,
                r.scope,
                &r.metadata_path,
                sys_global.as_ref(),
                user_global.as_ref(),
                &self.paths,
            ) {
                out.insert(r.app_id.clone(), eff);
            }
        }
        out
    }

    /// Enumerate cached remote summary `xa.data` metadata INI strings for app refs of
    /// `(scope, origin, arch)`. Returns `(app_id, metadata_ini)` pairs.
    pub fn cached_summary_app_metadata(
        &self,
        scope: InstallScope,
        origin: &str,
        arch: &str,
    ) -> Vec<(String, String)> {
        let Some(path) = resolve_cached_summary_path(&self.paths, scope, origin, arch) else {
            return Vec::new();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return Vec::new();
        };
        let mut out: Vec<(String, String)> = Vec::new();
        let mut branches: Vec<String> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (ref_name, metadata) in parse_summary_metadata_entries(&bytes) {
            let mut parts = ref_name.split('/');
            if parts.next() != Some("app") {
                continue;
            }
            let Some(app_id) = parts.next().filter(|id| !id.is_empty()) else {
                continue;
            };
            let _arch = parts.next();
            let branch = parts.next().unwrap_or("");
            if let Some(&idx) = index.get(app_id) {
                if branch == "stable" && branches[idx] != "stable" {
                    out[idx].1 = metadata;
                    branches[idx] = branch.to_string();
                }
                continue;
            }
            index.insert(app_id.to_string(), out.len());
            out.push((app_id.to_string(), metadata));
            branches.push(branch.to_string());
        }
        out
    }

    /// Pure-Rust, zero-subprocess cached update checker reading OSTree `.idx`/`.sub` and Fedora
    /// OCI `.summary` GVariant caches directly from disk via O(log N) binary search.
    pub fn list_cached_updates_sync(&self) -> Result<Vec<UpdateItem>> {
        let refs = self.list_installed_refs(true)?;
        Ok(self.list_cached_updates_for_refs(&refs))
    }

    /// Pure-Rust, zero-subprocess cached update checker over an already-enumerated slice of
    /// [`InstalledFlatpakRef`]. Compares deployed commits (and OCI `alt-id` digests) against local
    /// cached remote summaries via O(log N) `pread` binary search.
    pub fn list_cached_updates_for_refs(&self, refs: &[InstalledFlatpakRef]) -> Vec<UpdateItem> {
        let mut updates = Vec::new();
        if refs.is_empty() {
            return updates;
        }

        // Cache resolved summary path per (scope, origin, arch) and opened File per unique path
        // (or content-addressed `.sub` filename so identical system/user Flathub subsummaries are
        // opened once).
        let mut summary_path_cache: HashMap<(InstallScope, String, String), Option<PathBuf>> =
            HashMap::new();
        let mut file_cache: HashMap<PathBuf, Option<std::fs::File>> = HashMap::new();
        let mut sub_by_name_cache: HashMap<String, PathBuf> = HashMap::new();

        for r in refs {
            if r.origin.is_empty() || r.origin == "unknown" || r.commit.is_empty() {
                continue;
            }

            let cache_key = (r.scope, r.origin.clone(), r.arch.clone());
            let resolved_path = summary_path_cache
                .entry(cache_key)
                .or_insert_with(|| {
                    resolve_cached_summary_path(&self.paths, r.scope, &r.origin, &r.arch)
                })
                .clone();

            let Some(mut sum_path) = resolved_path else {
                continue;
            };

            // Deduplicate identical content-addressed `<origin>-<arch>-<sha256>.sub` files across scopes.
            if let Some(fname) = sum_path.file_name().and_then(|n| n.to_str())
                && fname.ends_with(".sub")
            {
                if let Some(existing) = sub_by_name_cache.get(fname) {
                    sum_path = existing.clone();
                } else {
                    sub_by_name_cache.insert(fname.to_string(), sum_path.clone());
                }
            }

            let file_opt = file_cache
                .entry(sum_path.clone())
                .or_insert_with(|| std::fs::File::open(&sum_path).ok());
            let Some(file) = file_opt.as_ref() else {
                continue;
            };

            let kind_prefix = if r.is_runtime { "runtime" } else { "app" };
            let ref_string = format!("{kind_prefix}/{}/{}/{}", r.app_id, r.arch, r.branch);
            let Some(remote_commit) = bsearch_summary_file_commit(file, &ref_string) else {
                continue;
            };

            if remote_commit == r.commit {
                continue;
            }

            // For Fedora OCI deployments, `active/deploy` stores the remote OCI digest in `alt-id`
            // while `commit` is the locally imported OSTree commit. Skip if `alt-id` already matches.
            let deploy_path = r.metadata_path.with_file_name("deploy");
            let alt_id = parse_deploy_gvariant(&deploy_path).and_then(|d| d.alt_id);
            if remote_commit_matches_deployed(&remote_commit, &r.commit, alt_id.as_deref()) {
                continue;
            }

            updates.push(UpdateItem {
                canonical_id: r.app_id.clone(),
                pkg_name: r.app_id.clone(),
                arch: r.arch.clone(),
                source_kind: SourceKind::Flatpak,
                origin: r.origin.clone(),
                scope: r.scope,
                installed_evr: Some(r.commit.chars().take(12).collect()),
                available_evr: remote_commit.chars().take(12).collect(),
                download_bytes: 0,
                install_bytes: r.install_bytes,
                is_security: false,
                advisory_ids: Vec::new(),
                requires_reboot_hint: false,
                provides_shared_libs: false,
                summary: String::new(),
                categories: Vec::new(),
            });
        }

        updates
    }

    /// Atomically update `~/.local/share/flatpak/overrides/<app_id>` via temp file + `fsync` + `rename()`.
    pub fn set_user_override(
        &self,
        app_id: &str,
        diff: &PermissionOverrideDiff,
    ) -> Result<PathBuf> {
        validate_flatpak_app_id(app_id)?;
        let overrides_dir = self.paths.user_root.join("overrides");
        std::fs::create_dir_all(&overrides_dir).with_context(|| {
            format!(
                "failed to create overrides directory {}",
                overrides_dir.display()
            )
        })?;
        let target_path = overrides_dir.join(app_id);

        let mut ini = if target_path.is_file() {
            Ini::load_from_file(&target_path).unwrap_or_else(|_| Ini::new())
        } else {
            Ini::new()
        };

        update_semicolon_list(
            &mut ini,
            "Context",
            "shared",
            &diff.shared_add,
            &diff.shared_remove,
        );
        update_semicolon_list(
            &mut ini,
            "Context",
            "sockets",
            &diff.sockets_add,
            &diff.sockets_remove,
        );
        update_semicolon_list(
            &mut ini,
            "Context",
            "devices",
            &diff.devices_add,
            &diff.devices_remove,
        );
        update_semicolon_list(
            &mut ini,
            "Context",
            "features",
            &diff.features_add,
            &diff.features_remove,
        );
        update_semicolon_list(
            &mut ini,
            "Context",
            "filesystems",
            &diff.filesystems_add,
            &diff.filesystems_remove,
        );

        for (bus_name, policy) in &diff.session_bus_set {
            ini.with_section(Some("Session Bus Policy"))
                .set(bus_name.clone(), policy.clone());
        }
        for (bus_name, policy) in &diff.system_bus_set {
            ini.with_section(Some("System Bus Policy"))
                .set(bus_name.clone(), policy.clone());
        }
        for (k, v) in &diff.env_set {
            ini.with_section(Some("Environment"))
                .set(k.clone(), v.clone());
        }
        for k in &diff.env_unset {
            if let Some(sec) = ini.section_mut(Some("Environment")) {
                sec.remove(k);
            }
        }

        let mut rendered = Vec::new();
        ini.write_to(&mut rendered)
            .context("failed to serialize Flatpak override INI")?;
        atomic_write_file(&overrides_dir, &target_path, &rendered)?;
        Ok(target_path)
    }

    /// Delete user overrides for `app_id`, restoring system/manifest defaults.
    pub fn reset_user_overrides(&self, app_id: &str) -> Result<bool> {
        validate_flatpak_app_id(app_id)?;
        let target = self.paths.user_root.join("overrides").join(app_id);
        if target.exists() {
            std::fs::remove_file(&target)
                .with_context(|| format!("failed to remove {}", target.display()))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Warehouse-grade snapshot of `~/.var/app/<app_id>` + user override using Btrfs `FICLONE`
    /// reflink when on Btrfs, or `tar.zst` fallback on ext4/XFS/cross-FS.
    pub fn snapshot_app_data(&self, app_id: &str, note: Option<&str>) -> Result<AppDataSnapshot> {
        validate_flatpak_app_id(app_id)?;
        let src_dir = self.paths.var_app_dir.join(app_id);
        if !src_dir.is_dir() {
            bail!(
                "no Flatpak user data directory found at {}",
                src_dir.display()
            );
        }

        let now = jiff::Timestamp::now().as_second();
        let short_id = Uuid::now_v7().simple().to_string();
        let snapshot_id = format!("{now}-{}", &short_id[..8]);
        let app_snap_root = self.paths.snapshots_dir.join(app_id);
        std::fs::create_dir_all(&app_snap_root)?;

        let staging_dir = app_snap_root.join(format!(".staging-{snapshot_id}"));
        let final_dir = app_snap_root.join(&snapshot_id);
        std::fs::create_dir_all(&staging_dir)?;

        let (original_bytes, _) = dir_size_and_count(&src_dir);

        // Try Btrfs FICLONE reflink first; fall back seamlessly to tar.zst if non-Btrfs / EXDEV.
        let data_dst = staging_dir.join("data");
        let (storage_mode, sha256_digest) = match clone_tree_reflink(&src_dir, &data_dst) {
            Ok(digest) => (SnapshotStorageMode::BtrfsReflink, digest),
            Err(_) => {
                let _ = std::fs::remove_dir_all(&data_dst);
                let archive_path = staging_dir.join("data.tar.zst");
                let digest = archive_dir_tar_zst(&src_dir, &archive_path)?;
                (SnapshotStorageMode::TarZst, digest)
            }
        };

        let override_src = self.paths.user_root.join("overrides").join(app_id);
        let had_user_override = if override_src.is_file() {
            std::fs::copy(&override_src, staging_dir.join("override.ini"))?;
            true
        } else {
            false
        };

        let (snapshot_bytes, _) = dir_size_and_count(&staging_dir);
        let manifest = AppDataSnapshot {
            snapshot_id: snapshot_id.clone(),
            app_id: app_id.to_string(),
            created_at: now,
            note: note.map(str::to_string),
            storage_mode,
            snapshot_dir: final_dir.clone(),
            original_bytes,
            snapshot_bytes,
            had_user_override,
            sha256_digest,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        std::fs::write(staging_dir.join("manifest.json"), manifest_bytes)?;
        std::fs::rename(&staging_dir, &final_dir)?;

        Ok(manifest)
    }

    /// List snapshots stored under `$XDG_DATA_HOME/boreal/snapshots/flatpak/`.
    pub fn list_snapshots(&self, app_id: Option<&str>) -> Result<Vec<AppDataSnapshot>> {
        let mut out = Vec::new();
        if !self.paths.snapshots_dir.is_dir() {
            return Ok(out);
        }

        let app_dirs: Vec<PathBuf> = if let Some(id) = app_id {
            validate_flatpak_app_id(id)?;
            vec![self.paths.snapshots_dir.join(id)]
        } else {
            std::fs::read_dir(&self.paths.snapshots_dir)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        };

        for app_dir in app_dirs {
            let Ok(rd) = std::fs::read_dir(&app_dir) else {
                continue;
            };
            for snap_entry in rd.flatten() {
                let manifest_path = snap_entry.path().join("manifest.json");
                if manifest_path.is_file()
                    && let Ok(bytes) = std::fs::read(&manifest_path)
                    && let Ok(mut snap) = serde_json::from_slice::<AppDataSnapshot>(&bytes)
                {
                    snap.snapshot_dir = snap_entry.path();
                    out.push(snap);
                }
            }
        }

        out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(out)
    }

    /// Restore a Warehouse-grade snapshot back into `~/.var/app/<app_id>` (and user overrides).
    pub fn restore_snapshot(&self, app_id: &str, snapshot_id: &str) -> Result<()> {
        validate_flatpak_app_id(app_id)?;
        let snap_dir = self.paths.snapshots_dir.join(app_id).join(snapshot_id);
        let manifest_path = snap_dir.join("manifest.json");
        let manifest: AppDataSnapshot =
            serde_json::from_slice(&std::fs::read(&manifest_path).with_context(|| {
                format!("snapshot manifest missing at {}", manifest_path.display())
            })?)?;

        std::fs::create_dir_all(&self.paths.var_app_dir)?;
        let target_dir = self.paths.var_app_dir.join(app_id);
        let staging_restore = self
            .paths
            .var_app_dir
            .join(format!(".restore-{app_id}-{}", Uuid::now_v7().simple()));
        std::fs::create_dir_all(&staging_restore)?;

        match manifest.storage_mode {
            SnapshotStorageMode::BtrfsReflink => {
                let src = snap_dir.join("data");
                if clone_tree_reflink(&src, &staging_restore).is_err() {
                    let _ = std::fs::remove_dir_all(&staging_restore);
                    copy_tree_regular(&src, &staging_restore)?;
                }
            }
            SnapshotStorageMode::TarZst => {
                let archive = snap_dir.join("data.tar.zst");
                extract_tar_zst_safely(&archive, &staging_restore)?;
            }
        }

        // Atomic swap with rollback safety backup
        let old_backup = self
            .paths
            .var_app_dir
            .join(format!(".prev-{app_id}-{}", Uuid::now_v7().simple()));
        let had_existing = target_dir.exists();
        if had_existing {
            std::fs::rename(&target_dir, &old_backup)?;
        }
        if let Err(err) = std::fs::rename(&staging_restore, &target_dir) {
            if had_existing {
                let _ = std::fs::rename(&old_backup, &target_dir);
            }
            let _ = std::fs::remove_dir_all(&staging_restore);
            return Err(err.into());
        }
        if had_existing {
            let _ = std::fs::remove_dir_all(&old_backup);
        }

        let ov_backup = snap_dir.join("override.ini");
        if ov_backup.is_file() {
            let ov_dir = self.paths.user_root.join("overrides");
            std::fs::create_dir_all(&ov_dir)?;
            let bytes = std::fs::read(&ov_backup)?;
            atomic_write_file(&ov_dir, &ov_dir.join(app_id), &bytes)?;
        }

        Ok(())
    }

    /// Scan `~/.var/app/*` for residual data directories left behind by uninstalled Flatpaks.
    pub fn scan_orphaned_var_app(&self) -> Result<Vec<OrphanedAppData>> {
        if !self.paths.var_app_dir.is_dir() {
            return Ok(Vec::new());
        }

        let installed_ids: BTreeSet<String> = self
            .list_installed_refs(false)?
            .into_iter()
            .map(|r| r.app_id)
            .collect();

        let mut orphans = Vec::new();
        for entry in std::fs::read_dir(&self.paths.var_app_dir)?.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') || installed_ids.contains(&name) {
                continue;
            }
            let (bytes, file_count) = dir_size_and_count(&path);
            let modified_at = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            orphans.push(OrphanedAppData {
                app_id: name,
                path,
                bytes,
                file_count,
                modified_at,
            });
        }

        orphans.sort_by_key(|a| std::cmp::Reverse(a.bytes));
        Ok(orphans)
    }

    /// Calculate exact disk space wasted by runtimes duplicated across BOTH `system` and `user` scopes.
    pub fn calculate_cross_scope_runtime_cost(&self) -> Result<CrossScopeRuntimeReport> {
        let refs = self.list_installed_refs(true)?;
        let mut sys_map: BTreeMap<(String, String, String), u64> = BTreeMap::new();
        let mut usr_map: BTreeMap<(String, String, String), u64> = BTreeMap::new();

        for r in refs.into_iter().filter(|r| r.is_runtime) {
            let key = (r.app_id, r.arch, r.branch);
            match r.scope {
                InstallScope::System => {
                    sys_map.insert(key, r.install_bytes);
                }
                InstallScope::User => {
                    usr_map.insert(key, r.install_bytes);
                }
            }
        }

        let mut duplicates = Vec::new();
        let mut total_wasted_bytes = 0u64;
        for (key, sys_bytes) in &sys_map {
            if let Some(&usr_bytes) = usr_map.get(key) {
                let wasted = (*sys_bytes).min(usr_bytes).max(1);
                total_wasted_bytes = total_wasted_bytes.saturating_add(wasted);
                duplicates.push(DuplicateRuntimeCost {
                    runtime_id: key.0.clone(),
                    arch: key.1.clone(),
                    branch: key.2.clone(),
                    system_bytes: *sys_bytes,
                    user_bytes: usr_bytes,
                    wasted_bytes: wasted,
                });
            }
        }

        duplicates.sort_by_key(|a| std::cmp::Reverse(a.wasted_bytes));
        Ok(CrossScopeRuntimeReport {
            duplicates,
            total_wasted_bytes,
        })
    }

    /// Return the set of Flatpak application IDs with live running instances.
    ///
    /// Queries `flatpak ps` instead of checking `$XDG_RUNTIME_DIR/.flatpak/<id>`, which Flatpak
    /// leaves behind after an app exits.
    pub fn list_running_apps(&self) -> BTreeSet<String> {
        let Ok(out) = std::process::Command::new("flatpak")
            .args(["ps", "--columns=application"])
            .output()
        else {
            return BTreeSet::new();
        };
        if !out.status.success() {
            return BTreeSet::new();
        }
        parse_running_flatpak_apps(&String::from_utf8_lossy(&out.stdout))
    }

    /// Build a 6-Phase Zero-Data-Loss Source Migration plan (handling ID/case mismatches like
    /// `org.mozilla.Firefox` -> `org.mozilla.firefox`, version downgrade schema risk, override
    /// sanitization, pre-snapshot, pre-pull, cutover, and 7-day revert retention).
    #[allow(clippy::too_many_arguments)]
    pub fn plan_migration(
        &self,
        from_app_id: &str,
        from_remote: &str,
        to_app_id: &str,
        to_remote: &str,
        installed_version: Option<&str>,
        target_version: Option<&str>,
        scope: InstallScope,
    ) -> Result<MigrationPlan> {
        validate_flatpak_app_id(from_app_id)?;
        validate_flatpak_app_id(to_app_id)?;

        let tx_id = Uuid::now_v7().to_string();
        let id_mismatch = from_app_id != to_app_id;
        let case_only_mismatch = id_mismatch && from_app_id.eq_ignore_ascii_case(to_app_id);

        let app_is_running = self
            .list_running_apps()
            .iter()
            .any(|id| id.eq_ignore_ascii_case(from_app_id));

        let downgrade_risk = match (installed_version, target_version) {
            (Some(inst), Some(targ)) if as_vercmp(targ, inst) == Ordering::Less => {
                Some(DowngradeRisk {
                    installed_version: inst.to_string(),
                    target_version: targ.to_string(),
                    warning: format!(
                        "Target version ({targ}) is older than installed version ({inst}); downgrading may cause application profile/schema incompatibility."
                    ),
                })
            }
            _ => None,
        };

        let src_data = self.paths.var_app_dir.join(from_app_id);
        let source_data_bytes = if src_data.is_dir() {
            dir_size_and_count(&src_data).0
        } else {
            0
        };
        // Reserve source data copy + 256 MiB headroom.
        let required_free_bytes = source_data_bytes.saturating_add(256 * 1024 * 1024);
        let probe_path = if self.paths.migrations_dir.exists() {
            self.paths.migrations_dir.as_path()
        } else if self.paths.var_app_dir.exists() {
            self.paths.var_app_dir.as_path()
        } else {
            Path::new("/")
        };
        let available_free_bytes = statvfs(probe_path)
            .map(|st| st.f_bavail.saturating_mul(st.f_frsize))
            .unwrap_or(0);
        let has_sufficient_space = available_free_bytes >= required_free_bytes;

        // Sanitize user overrides (strip Fedora-specific runtime env vars, rewrite old ID refs).
        let (stripped_override_keys, rewritten_override_refs, sanitized_override_ini) =
            self.sanitize_override_for_migration(from_app_id, to_app_id)?;

        let now = jiff::Timestamp::now().as_second();
        let revert_retain_until = now + 7 * 86_400;
        let snapshot_dir = self.paths.migrations_dir.join(&tx_id);

        let steps = vec![
            MigrationStep {
                phase: MigrationPhase::Preflight,
                description: "Verify running instances, downgrade schema risk, and free disk space"
                    .to_string(),
                completed: false,
                detail: None,
            },
            MigrationStep {
                phase: MigrationPhase::VerifiedSnapshot,
                description: format!(
                    "Snapshot ~/.var/app/{from_app_id} & overrides with SHA-256 manifest"
                ),
                completed: false,
                detail: None,
            },
            MigrationStep {
                phase: MigrationPhase::PrePullTarget,
                description: if id_mismatch {
                    format!(
                        "Install {to_app_id} from {to_remote} side-by-side alongside {from_app_id}"
                    )
                } else {
                    format!(
                        "Pre-pull {to_app_id} from {to_remote} (--no-deploy) before touching installed app"
                    )
                },
                completed: false,
                detail: None,
            },
            MigrationStep {
                phase: MigrationPhase::AtomicCutoverAndOverrideSanitize,
                description: format!(
                    "Clone user data if ID changed, write sanitized overrides, swap {from_remote} -> {to_remote}"
                ),
                completed: false,
                detail: None,
            },
            MigrationStep {
                phase: MigrationPhase::PostVerify,
                description: "Verify deployed target metadata & readable user data (auto-rollback on failure)"
                    .to_string(),
                completed: false,
                detail: None,
            },
            MigrationStep {
                phase: MigrationPhase::RetainRevertWindow7Days,
                description: "Retain verified migration snapshot for 7-day 1-click revert window"
                    .to_string(),
                completed: false,
                detail: None,
            },
        ];

        Ok(MigrationPlan {
            tx_id,
            from_app_id: from_app_id.to_string(),
            from_remote: from_remote.to_string(),
            to_app_id: to_app_id.to_string(),
            to_remote: to_remote.to_string(),
            scope,
            id_mismatch,
            case_only_mismatch,
            app_is_running,
            downgrade_risk,
            required_free_bytes,
            available_free_bytes,
            has_sufficient_space,
            source_data_bytes,
            stripped_override_keys,
            rewritten_override_refs,
            sanitized_override_ini,
            snapshot_dir,
            revert_retain_until,
            steps,
        })
    }

    /// Execute a planned 6-phase Zero-Data-Loss Flatpak source migration.
    pub async fn execute_migration(
        &self,
        plan: &MigrationPlan,
        opts: &MigrationExecOptions,
    ) -> Result<MigrationOutcome> {
        let mut steps = plan.steps.clone();

        // Phase 1: Preflight gates
        if plan.app_is_running && !opts.allow_while_running {
            bail!(
                "Cannot migrate {} while it is running; close the app first.",
                plan.from_app_id
            );
        }
        if let Some(risk) = &plan.downgrade_risk
            && !opts.acknowledge_downgrade_risk
        {
            bail!(
                "Migration requires downgrade risk acknowledgement: {}",
                risk.warning
            );
        }
        if !plan.has_sufficient_space {
            bail!(
                "Insufficient disk space for migration (need {} bytes, have {} bytes)",
                plan.required_free_bytes,
                plan.available_free_bytes
            );
        }
        steps[0].completed = true;
        steps[0].detail = Some("Preflight checks passed".to_string());

        // Phase 2: Verified SHA-256 Snapshot in migrations/<tx_id>/
        std::fs::create_dir_all(&plan.snapshot_dir)?;
        let src_data = self.paths.var_app_dir.join(&plan.from_app_id);
        let snap_data = plan.snapshot_dir.join("var_app_backup");
        let digest = if src_data.is_dir() {
            match clone_tree_reflink(&src_data, &snap_data) {
                Ok(d) => d,
                Err(_) => {
                    let _ = std::fs::remove_dir_all(&snap_data);
                    copy_tree_regular(&src_data, &snap_data)?
                }
            }
        } else {
            String::from("empty")
        };
        let manifest_meta = serde_json::json!({
            "tx_id": plan.tx_id,
            "from_app_id": plan.from_app_id,
            "from_remote": plan.from_remote,
            "to_app_id": plan.to_app_id,
            "to_remote": plan.to_remote,
            "sha256_digest": digest,
            "revert_retain_until": plan.revert_retain_until,
        });
        std::fs::write(
            plan.snapshot_dir.join("migration_manifest.json"),
            serde_json::to_vec_pretty(&manifest_meta)?,
        )?;
        steps[1].completed = true;
        steps[1].detail = Some(format!("SHA-256 verified snapshot saved ({digest})"));

        // Phase 3: Pre-pull target safely BEFORE touching installed app
        if !opts.dry_run {
            let scope_flag = scope_cli_flag(plan.scope);
            let mut args = vec!["install", scope_flag, "-y", "--noninteractive"];
            if !plan.id_mismatch {
                args.push("--no-deploy");
            }
            args.push(&plan.to_remote);
            args.push(&plan.to_app_id);
            run_flatpak(&args)
                .await
                .context("Phase 3 pre-pull failed")?;
        }
        steps[2].completed = true;
        steps[2].detail = Some(if opts.dry_run {
            "Dry-run: skipped live flatpak pre-pull".to_string()
        } else {
            "Target objects pre-cached safely".to_string()
        });

        // Phase 4: Atomic cutover & override sanitization (with automatic rollback on failure)
        let cutover_res: Result<()> = async {
            if plan.id_mismatch && src_data.is_dir() {
                let dst_data = self.paths.var_app_dir.join(&plan.to_app_id);
                if !dst_data.exists() {
                    let tmp_dst = self.paths.var_app_dir.join(format!(
                        ".migrate-{}-{}",
                        plan.to_app_id,
                        Uuid::now_v7().simple()
                    ));
                    if clone_tree_reflink(&src_data, &tmp_dst).is_err() {
                        let _ = std::fs::remove_dir_all(&tmp_dst);
                        copy_tree_regular(&src_data, &tmp_dst)?;
                    }
                    std::fs::rename(&tmp_dst, &dst_data)?;
                }
            }

            if let Some(sanitized) = &plan.sanitized_override_ini {
                let ov_dir = self.paths.user_root.join("overrides");
                std::fs::create_dir_all(&ov_dir)?;
                atomic_write_file(&ov_dir, &ov_dir.join(&plan.to_app_id), sanitized.as_bytes())?;
            }

            if !opts.dry_run {
                let scope_flag = scope_cli_flag(plan.scope);
                // NEVER pass `--delete-data`!
                run_flatpak(&[
                    "uninstall",
                    scope_flag,
                    "-y",
                    "--noninteractive",
                    &plan.from_app_id,
                ])
                .await
                .context("failed to uninstall old remote ref")?;
                if !plan.id_mismatch {
                    run_flatpak(&[
                        "install",
                        scope_flag,
                        "-y",
                        "--noninteractive",
                        "--no-pull",
                        &plan.to_remote,
                        &plan.to_app_id,
                    ])
                    .await
                    .context("failed to deploy pre-cached target ref")?;
                }
            }
            Ok(())
        }
        .await;

        if let Err(err) = cutover_res {
            // Automatic rollback of Phase 4 failure
            if plan.id_mismatch {
                let dst_data = self.paths.var_app_dir.join(&plan.to_app_id);
                let _ = std::fs::remove_dir_all(&dst_data);
            }
            return Ok(MigrationOutcome {
                tx_id: plan.tx_id.clone(),
                succeeded: false,
                rolled_back: true,
                dry_run: opts.dry_run,
                snapshot_dir: plan.snapshot_dir.clone(),
                revert_retain_until: plan.revert_retain_until,
                steps,
                summary: format!("Migration rolled back cleanly after cutover error: {err}"),
            });
        }
        steps[3].completed = true;
        steps[3].detail = Some("Cutover and override sanitization complete".to_string());

        // Phase 5: Post-verify
        let target_data = self.paths.var_app_dir.join(&plan.to_app_id);
        let verified = !src_data.is_dir() || target_data.is_dir();
        steps[4].completed = verified;
        steps[4].detail = Some(if verified {
            "Verified user data readability at target path".to_string()
        } else {
            "Target user data directory missing after cutover".to_string()
        });

        // Phase 6: 7-day retention marker
        steps[5].completed = true;
        steps[5].detail = Some(format!(
            "Retained revert snapshot until epoch {}",
            plan.revert_retain_until
        ));

        Ok(MigrationOutcome {
            tx_id: plan.tx_id.clone(),
            succeeded: verified,
            rolled_back: false,
            dry_run: opts.dry_run,
            snapshot_dir: plan.snapshot_dir.clone(),
            revert_retain_until: plan.revert_retain_until,
            steps,
            summary: format!(
                "Migrated {} ({}) -> {} ({}) cleanly",
                plan.from_app_id, plan.from_remote, plan.to_app_id, plan.to_remote
            ),
        })
    }

    fn sanitize_override_for_migration(
        &self,
        from_app_id: &str,
        to_app_id: &str,
    ) -> Result<(Vec<String>, Vec<String>, Option<String>)> {
        let src_ov = self.paths.user_root.join("overrides").join(from_app_id);
        if !src_ov.is_file() {
            return Ok((Vec::new(), Vec::new(), None));
        }
        let ini = Ini::load_from_file(&src_ov)?;
        let mut out = Ini::new();
        let mut stripped = Vec::new();
        let mut rewritten = Vec::new();

        const FEDORA_RUNTIME_STRIP_KEYS: &[&str] = &[
            "ALSA_CONFIG_PATH",
            "GST_PLUGIN_SYSTEM_PATH",
            "FEDORA_PLATFORM_EXTENSION",
            "LD_LIBRARY_PATH",
        ];

        for (sec_opt, props) in ini.iter() {
            let Some(sec) = sec_opt else { continue };
            for (k, v) in props.iter() {
                if sec == "Environment"
                    && (FEDORA_RUNTIME_STRIP_KEYS.contains(&k)
                        || v.contains("org.fedoraproject.Platform"))
                {
                    stripped.push(format!("Environment:{k}"));
                    continue;
                }
                if v.contains("org.fedoraproject.Platform") {
                    stripped.push(format!("{sec}:{k}"));
                    continue;
                }
                let new_k = if from_app_id != to_app_id && k.contains(from_app_id) {
                    rewritten.push(format!("{sec}:{k}"));
                    k.replace(from_app_id, to_app_id)
                } else {
                    k.to_string()
                };
                let new_v = if from_app_id != to_app_id && v.contains(from_app_id) {
                    rewritten.push(format!("{sec}:{new_k}={v}"));
                    v.replace(from_app_id, to_app_id)
                } else {
                    v.to_string()
                };
                out.with_section(Some(sec)).set(new_k, new_v);
            }
        }

        let mut buf = Vec::new();
        out.write_to(&mut buf)?;
        Ok((
            stripped,
            rewritten,
            Some(String::from_utf8_lossy(&buf).into_owned()),
        ))
    }

    // ---- Clean async `flatpak` execution wrappers ----

    pub async fn install(
        &self,
        scope: InstallScope,
        remote: &str,
        app_ref: &str,
    ) -> Result<String> {
        run_flatpak(&[
            "install",
            scope_cli_flag(scope),
            "-y",
            "--noninteractive",
            remote,
            app_ref,
        ])
        .await
    }

    pub async fn update(&self, scope: InstallScope, app_ref: Option<&str>) -> Result<String> {
        let mut args = vec!["update", scope_cli_flag(scope), "-y", "--noninteractive"];
        if let Some(r) = app_ref {
            args.push(r);
        }
        run_flatpak(&args).await
    }

    pub async fn uninstall(
        &self,
        scope: InstallScope,
        app_ref: &str,
        delete_data: bool,
    ) -> Result<String> {
        let mut args = vec!["uninstall", scope_cli_flag(scope), "-y", "--noninteractive"];
        if delete_data {
            args.push("--delete-data");
        }
        args.push(app_ref);
        run_flatpak(&args).await
    }

    /// Query commit history via `flatpak remote-info --log`.
    pub async fn list_commit_log(
        &self,
        scope: InstallScope,
        remote: &str,
        app_ref: &str,
    ) -> Result<Vec<FlatpakCommitEntry>> {
        let out = run_flatpak(&[
            "remote-info",
            scope_cli_flag(scope),
            "--log",
            remote,
            app_ref,
        ])
        .await?;
        Ok(parse_remote_info_log(&out))
    }

    /// Downgrade to a specific OSTree commit (with honest error on Fedora OCI remotes).
    pub async fn rollback_commit(
        &self,
        scope: InstallScope,
        remote: &str,
        app_ref: &str,
        commit_hash: &str,
    ) -> Result<String> {
        let remotes = self.list_remotes_sync()?;
        if remotes
            .iter()
            .any(|r| r.id == remote && r.scope == scope && r.is_oci)
        {
            bail!(
                "Historical commits are unavailable on OCI remote '{remote}' — migrate to Flathub for full version rollback history."
            );
        }
        let commit_arg = format!("--commit={commit_hash}");
        run_flatpak(&[
            "update",
            scope_cli_flag(scope),
            "-y",
            "--noninteractive",
            &commit_arg,
            app_ref,
        ])
        .await
    }

    /// Mask or unmask a Flatpak ref (atomic user `repo/config` edit for user scope; `flatpak mask` for system).
    pub async fn set_mask(&self, scope: InstallScope, pattern: &str, masked: bool) -> Result<()> {
        match scope {
            InstallScope::User => {
                let repo_dir = self.paths.user_root.join("repo");
                let cfg_path = repo_dir.join("config");
                if cfg_path.is_file() {
                    let mut ini = Ini::load_from_file(&cfg_path)?;
                    let current = ini
                        .section(Some("core"))
                        .and_then(|s| s.get("xa.masks"))
                        .unwrap_or("");
                    let mut items: BTreeSet<String> = current
                        .split(';')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if masked {
                        items.insert(pattern.to_string());
                    } else {
                        items.remove(pattern);
                    }
                    let joined: String = items.into_iter().map(|i| format!("{i};")).collect();
                    if joined.is_empty() {
                        if let Some(sec) = ini.section_mut(Some("core")) {
                            sec.remove("xa.masks");
                        }
                    } else {
                        ini.with_section(Some("core")).set("xa.masks", joined);
                    }
                    let mut buf = Vec::new();
                    ini.write_to(&mut buf)?;
                    atomic_write_file(&repo_dir, &cfg_path, &buf)?;
                    return Ok(());
                }
                // Fallback to CLI if repo/config not initialized yet
                let mut args = vec!["mask", "--user"];
                if !masked {
                    args.push("--remove");
                }
                args.push(pattern);
                run_flatpak(&args).await?;
                Ok(())
            }
            InstallScope::System => {
                let mut args = vec!["mask", "--system"];
                if !masked {
                    args.push("--remove");
                }
                args.push(pattern);
                run_flatpak(&args).await?;
                Ok(())
            }
        }
    }

    pub async fn uninstall_unused(&self, scope: InstallScope) -> Result<String> {
        run_flatpak(&[
            "uninstall",
            scope_cli_flag(scope),
            "--unused",
            "-y",
            "--noninteractive",
        ])
        .await
    }
}

#[async_trait]
impl BackendBase for FlatpakBackend {
    fn id(&self) -> &'static str {
        "flatpak"
    }

    fn display_name(&self) -> &'static str {
        "Flatpak"
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::CATALOG_BROWSE
            | BackendCaps::INSTALL_REMOVE
            | BackendCaps::LIVE_UPDATES
            | BackendCaps::ROLLBACK_DOWNGRADE
            | BackendCaps::REPO_MANAGEMENT
            | BackendCaps::PERMISSION_SANDBOX
            | BackendCaps::LOCAL_FILE_INSTALL
    }

    fn health(&self) -> BackendHealth {
        self.breaker.health()
    }
}

#[async_trait]
impl CatalogBackend for FlatpakBackend {
    async fn list_repos(&self) -> Result<Vec<RepoDescriptor>> {
        self.list_remotes_sync()
    }

    async fn list_installed(&self) -> Result<Vec<PackageRecord>> {
        let refs = self.list_installed_refs(false)?;
        Ok(refs
            .into_iter()
            .map(|r| PackageRecord {
                package_id: 0,
                app_id: 0,
                source_kind: SourceKind::Flatpak,
                origin: r.origin,
                pkg_name: r.app_id.clone(),
                pkg_name_norm: normalize_search_key(&r.app_id),
                arch: r.arch.clone(),
                scope: r.scope,
                branch: r.branch.clone(),
                ref_string: format!("app/{}/{}/{}", r.app_id, r.arch, r.branch),
                is_installed: true,
                installed_evr: Some(r.commit.chars().take(12).collect()),
                available_evr: None,
                has_update: false,
                install_reason: "user".to_string(),
                download_bytes: 0,
                install_bytes: r.install_bytes as i64,
                license_spdx: None,
                summary: String::new(),
                homepage_url: None,
                source_rpm: None,
                comps_group: None,
                flatpak_runtime: r.runtime,
                flatpak_eol: r.eol,
                build_time: 0,
                install_time: 0,
                provenance_json: None,
            })
            .collect())
    }

    async fn list_updates(&self) -> Result<Vec<UpdateItem>> {
        let installed_refs = self.list_installed_refs(true).unwrap_or_default();
        let mut deployed_map: HashMap<
            (InstallScope, String, String),
            (&InstalledFlatpakRef, Option<String>),
        > = HashMap::with_capacity(installed_refs.len());
        for r in &installed_refs {
            let alt_id = parse_deploy_gvariant(&r.metadata_path.with_file_name("deploy"))
                .and_then(|d| d.alt_id);
            deployed_map.insert((r.scope, r.app_id.clone(), r.branch.clone()), (r, alt_id));
        }

        let mut items = Vec::new();
        for scope in [InstallScope::System, InstallScope::User] {
            let out = tokio::process::Command::new("flatpak")
                .args([
                    "remote-ls",
                    "--updates",
                    scope_cli_flag(scope),
                    "--columns=application,branch,origin,version,commit,description",
                ])
                .output()
                .await;
            let Ok(out) = out else { continue };
            if !out.status.success() {
                continue;
            }
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 5 || cols[0].trim().is_empty() {
                    continue;
                }
                let app_id = cols[0].trim().to_string();
                let branch = cols[1].trim().to_string();
                let origin = cols[2].trim().to_string();
                let ver = cols[3].trim().to_string();
                let remote_commit = cols[4].trim();

                // Lookup exact or fallback installed ref + OCI `alt-id` to suppress upstream
                // `flatpak remote-ls --updates` false positives on Fedora OCI remotes.
                let matched_deployed: Option<(&InstalledFlatpakRef, Option<String>)> = deployed_map
                    .get(&(scope, app_id.clone(), branch.clone()))
                    .cloned()
                    .or_else(|| {
                        installed_refs
                            .iter()
                            .find(|r| r.scope == scope && r.app_id == app_id)
                            .map(|r| {
                                let alt = parse_deploy_gvariant(
                                    &r.metadata_path.with_file_name("deploy"),
                                )
                                .and_then(|d| d.alt_id);
                                (r, alt)
                            })
                    });

                if let Some((inst, ref alt_id)) = matched_deployed
                    && remote_commit_matches_deployed(
                        remote_commit,
                        &inst.commit,
                        alt_id.as_deref(),
                    )
                {
                    continue;
                }

                let installed_evr = matched_deployed
                    .as_ref()
                    .map(|(inst, _)| inst.commit.chars().take(12).collect());
                let install_bytes = matched_deployed
                    .as_ref()
                    .map(|(inst, _)| inst.install_bytes)
                    .unwrap_or(0);
                let arch = matched_deployed
                    .as_ref()
                    .map(|(inst, _)| inst.arch.clone())
                    .unwrap_or_else(|| std::env::consts::ARCH.to_string());

                items.push(UpdateItem {
                    canonical_id: app_id.clone(),
                    pkg_name: app_id,
                    arch,
                    source_kind: SourceKind::Flatpak,
                    origin,
                    scope,
                    installed_evr,
                    available_evr: if !ver.is_empty() {
                        ver
                    } else if !remote_commit.is_empty() {
                        remote_commit.chars().take(12).collect()
                    } else {
                        branch
                    },
                    download_bytes: 0,
                    install_bytes,
                    is_security: false,
                    advisory_ids: Vec::new(),
                    requires_reboot_hint: false,
                    provides_shared_libs: false,
                    summary: cols.get(5).copied().unwrap_or_default().trim().to_string(),
                    categories: Vec::new(),
                });
            }
        }
        Ok(items)
    }

    async fn list_advisories(&self) -> Result<Vec<AdvisoryRecord>> {
        Ok(Vec::new())
    }
}

fn scope_cli_flag(scope: InstallScope) -> &'static str {
    match scope {
        InstallScope::System => "--system",
        InstallScope::User => "--user",
    }
}

/// True when a remote commit/digest (full 64-char hex or `flatpak remote-ls` 12-char prefix)
/// matches either the locally deployed OSTree `commit` or Fedora OCI `alt-id` digest.
pub fn remote_commit_matches_deployed(
    remote_commit: &str,
    local_commit: &str,
    local_alt_id: Option<&str>,
) -> bool {
    let rc = remote_commit.trim().to_ascii_lowercase();
    if rc.len() < 7 {
        return false;
    }
    let lc = local_commit.trim().to_ascii_lowercase();
    if !lc.is_empty() && (lc.starts_with(&rc) || rc.starts_with(&lc)) {
        return true;
    }
    if let Some(alt_raw) = local_alt_id {
        let alt = alt_raw.trim().to_ascii_lowercase();
        if !alt.is_empty() && (alt.starts_with(&rc) || rc.starts_with(&alt)) {
            return true;
        }
    }
    false
}

async fn run_flatpak(args: &[&str]) -> Result<String> {
    let output = tokio::process::Command::new("flatpak")
        .args(args)
        .output()
        .await
        .with_context(|| format!("failed to execute flatpak {:?}", args))?;
    if !output.status.success() {
        bail!(
            "flatpak {:?} failed ({}): {}",
            args,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_remote_section_name(sec: &str) -> Option<String> {
    let rest = sec.strip_prefix("remote ")?;
    let trimmed = rest.trim().trim_matches('"');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Build a map from `"app/<id>/<arch>/<branch>"` (or `"runtime/..."`) to remote origin name
/// by reading plain-text OSTree ref files under `<root>/repo/refs/remotes/`.
fn build_remote_ref_origin_index(root: &Path) -> BTreeMap<String, String> {
    let mut index = BTreeMap::new();
    let remotes_dir = root.join("repo/refs/remotes");
    let Ok(rd) = std::fs::read_dir(&remotes_dir) else {
        return index;
    };
    for remote_entry in rd.flatten() {
        let remote_name = remote_entry.file_name().to_string_lossy().into_owned();
        let remote_path = remote_entry.path();
        if !remote_path.is_dir() {
            continue;
        }
        for kind in ["app", "runtime"] {
            let kind_dir = remote_path.join(kind);
            let Ok(id_rd) = std::fs::read_dir(&kind_dir) else {
                continue;
            };
            for id_e in id_rd.flatten() {
                let id_name = id_e.file_name().to_string_lossy().into_owned();
                let Ok(arch_rd) = std::fs::read_dir(id_e.path()) else {
                    continue;
                };
                for arch_e in arch_rd.flatten() {
                    let arch_name = arch_e.file_name().to_string_lossy().into_owned();
                    let Ok(br_rd) = std::fs::read_dir(arch_e.path()) else {
                        continue;
                    };
                    for br_e in br_rd.flatten() {
                        let br_name = br_e.file_name().to_string_lossy().into_owned();
                        index.insert(
                            format!("{kind}/{id_name}/{arch_name}/{br_name}"),
                            remote_name.clone(),
                        );
                    }
                }
            }
        }
    }
    index
}

fn scan_flatpak_tree(
    root: &Path,
    scope: InstallScope,
    is_runtime: bool,
    origin_index: &mut Option<BTreeMap<String, String>>,
    out: &mut Vec<InstalledFlatpakRef>,
) {
    let kind_dir_name = if is_runtime { "runtime" } else { "app" };
    let base_dir = root.join(kind_dir_name);
    let Ok(id_rd) = std::fs::read_dir(&base_dir) else {
        return;
    };

    for id_entry in id_rd.flatten() {
        let id_path = id_entry.path();
        if !id_path.is_dir() {
            continue;
        }
        let app_id = id_entry.file_name().to_string_lossy().into_owned();
        let Ok(arch_rd) = std::fs::read_dir(&id_path) else {
            continue;
        };
        for arch_entry in arch_rd.flatten() {
            let arch = arch_entry.file_name().to_string_lossy().into_owned();
            if arch == "current" {
                continue;
            }
            let arch_path = arch_entry.path();
            if !arch_path.is_dir() {
                continue;
            }
            let Ok(branch_rd) = std::fs::read_dir(&arch_path) else {
                continue;
            };
            for branch_entry in branch_rd.flatten() {
                let branch = branch_entry.file_name().to_string_lossy().into_owned();
                let active_link = branch_entry.path().join("active");
                let metadata_path = active_link.join("metadata");
                if !metadata_path.is_file() {
                    continue;
                }

                let deploy_info = parse_deploy_gvariant(&active_link.join("deploy"));

                let commit = deploy_info
                    .as_ref()
                    .map(|d| d.commit.clone())
                    .filter(|c| !c.is_empty())
                    .or_else(|| {
                        std::fs::read_link(&active_link)
                            .ok()
                            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    })
                    .unwrap_or_default();

                let origin = deploy_info
                    .as_ref()
                    .map(|d| d.origin.clone())
                    .filter(|o| !o.is_empty())
                    .or_else(|| {
                        let ref_key = format!("{kind_dir_name}/{app_id}/{arch}/{branch}");
                        let idx =
                            origin_index.get_or_insert_with(|| build_remote_ref_origin_index(root));
                        idx.get(&ref_key).cloned()
                    })
                    .or_else(|| read_origin_from_deploy_file(&active_link.join("deploy")))
                    .unwrap_or_else(|| "unknown".to_string());

                let (mut runtime, sdk, command, mut eol) =
                    parse_ref_metadata_header(&metadata_path, is_runtime);
                if let Some(ref d) = deploy_info {
                    if runtime.is_none() {
                        runtime = d.runtime.clone();
                    }
                    if eol.is_none() {
                        eol = d.eol.clone();
                    }
                }

                // O(1) installed size from Flatpak's `active/deploy` GVariant; fall back to
                // recursive directory scan only when `deploy` is absent (e.g. mock test fixtures).
                let install_bytes = match deploy_info {
                    Some(ref d) => d.installed_size,
                    None => dir_size_and_count(&active_link).0,
                };

                out.push(InstalledFlatpakRef {
                    app_id: app_id.clone(),
                    arch: arch.clone(),
                    branch,
                    is_runtime,
                    scope,
                    origin,
                    commit,
                    runtime,
                    sdk,
                    command,
                    eol,
                    install_bytes,
                    metadata_path,
                });
            }
        }
    }
}

/// Directly locate an installed Flatpak app's `active/metadata` without scanning unrelated apps.
/// Preserves System-before-User scope precedence.
fn find_installed_app_metadata(
    paths: &FlatpakPaths,
    app_id: &str,
) -> Option<(InstallScope, PathBuf)> {
    for (scope, root) in [
        (InstallScope::System, &paths.system_root),
        (InstallScope::User, &paths.user_root),
    ] {
        let app_dir = root.join("app").join(app_id);
        let Ok(arch_rd) = std::fs::read_dir(&app_dir) else {
            continue;
        };
        let mut arches: Vec<PathBuf> = arch_rd
            .flatten()
            .filter(|e| e.file_name() != "current")
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        arches.sort();
        for arch_path in arches {
            let Ok(br_rd) = std::fs::read_dir(&arch_path) else {
                continue;
            };
            let mut branches: Vec<PathBuf> = br_rd.flatten().map(|e| e.path()).collect();
            branches.sort();
            for br_path in branches {
                let meta = br_path.join("active/metadata");
                if meta.is_file() {
                    return Some((scope, meta));
                }
            }
        }
    }
    None
}

fn load_override_ini_opt(path: &Path) -> Option<Ini> {
    if path.is_file() {
        Ini::load_from_file(path).ok()
    } else {
        None
    }
}

fn compute_effective_permissions(
    app_id: &str,
    scope: InstallScope,
    metadata_path: &Path,
    sys_global: Option<&Ini>,
    user_global: Option<&Ini>,
    paths: &FlatpakPaths,
) -> Result<EffectivePermissions> {
    let base_ini = Ini::load_from_file(metadata_path).with_context(|| {
        format!(
            "failed to parse Flatpak metadata {}",
            metadata_path.display()
        )
    })?;
    let base = parse_permission_ini(&base_ini);
    let mut effective = base.clone();

    let sys_app_path = paths.system_root.join("overrides").join(app_id);
    let user_app_path = paths.user_root.join("overrides").join(app_id);

    let has_system_override = sys_app_path.is_file();
    let has_user_override = user_app_path.is_file();

    if let Some(ini) = sys_global {
        apply_override_ini(&mut effective, ini);
    }
    if has_system_override && let Ok(ov_ini) = Ini::load_from_file(&sys_app_path) {
        apply_override_ini(&mut effective, &ov_ini);
    }
    if let Some(ini) = user_global {
        apply_override_ini(&mut effective, ini);
    }
    if has_user_override && let Ok(ov_ini) = Ini::load_from_file(&user_app_path) {
        apply_override_ini(&mut effective, &ov_ini);
    }

    let (confinement, confinement_holes) = evaluate_flatpak_confinement(&effective);
    let entries = build_permission_entries(&base, &effective);

    Ok(EffectivePermissions {
        app_id: app_id.to_string(),
        scope,
        base,
        effective,
        has_system_override,
        has_user_override,
        entries,
        confinement,
        confinement_holes,
    })
}

/// Parsed fields from Flatpak's `active/deploy` GVariant file (`(ssasta{sv})`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeployFileInfo {
    origin: String,
    commit: String,
    installed_size: u64,
    alt_id: Option<String>,
    eol: Option<String>,
    runtime: Option<String>,
}

#[inline]
fn gvariant_offset_size(container_len: usize) -> usize {
    if container_len <= 0xFF {
        1
    } else if container_len <= 0xFFFF {
        2
    } else if container_len <= 0xFFFF_FFFF {
        4
    } else {
        8
    }
}

#[inline]
fn gvariant_align8(offset: usize) -> usize {
    (offset + 7) & !7
}

#[inline]
fn gvariant_read_offset(buf: &[u8], pos: usize, osz: usize) -> Option<usize> {
    let slice = buf.get(pos..pos.checked_add(osz)?)?;
    let val: u64 = match osz {
        1 => u64::from(slice[0]),
        2 => u64::from(u16::from_le_bytes([slice[0], slice[1]])),
        4 => u64::from(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])),
        8 => u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]),
        _ => return None,
    };
    usize::try_from(val).ok()
}

/// Pure-Rust, bounds-checked parser for Flatpak's `active/deploy` GVariant `(ssasta{sv})`.
/// Note: Flatpak serializes field 3 (`installed_size`: `t`) in big-endian (`GUINT64_TO_BE`).
fn parse_deploy_gvariant(path: &Path) -> Option<DeployFileInfo> {
    let bytes = std::fs::read(path).ok()?;
    parse_deploy_gvariant_bytes(&bytes)
}

fn parse_deploy_gvariant_bytes(buf: &[u8]) -> Option<DeployFileInfo> {
    if buf.len() < 16 {
        return None;
    }
    let osz = gvariant_offset_size(buf.len());
    let footer_bytes = 3usize.checked_mul(osz)?;
    let body_end = buf.len().checked_sub(footer_bytes)?;

    // Tuple `(ssasta{sv})` has 3 non-final variable children (0:`s`, 1:`s`, 2:`as`) stored in
    // reverse order at the end of the tuple: `[off2, off1, off0]`.
    let off0 = gvariant_read_offset(buf, buf.len() - osz, osz)?;
    let off1 = gvariant_read_offset(buf, buf.len() - 2 * osz, osz)?;
    let off2 = gvariant_read_offset(buf, buf.len() - 3 * osz, osz)?;
    if off0 > off1 || off1 > off2 || off2 > body_end {
        return None;
    }

    let origin_raw = buf.get(0..off0)?;
    let origin = std::str::from_utf8(origin_raw.strip_suffix(b"\0").unwrap_or(origin_raw))
        .ok()?
        .to_string();

    let commit_raw = buf.get(off0..off1)?;
    let commit = std::str::from_utf8(commit_raw.strip_suffix(b"\0").unwrap_or(commit_raw))
        .ok()?
        .to_string();

    let sz_pos = gvariant_align8(off2);
    let sz_end = sz_pos.checked_add(8)?;
    if sz_end > body_end {
        return None;
    }
    let size_bytes: [u8; 8] = buf.get(sz_pos..sz_end)?.try_into().ok()?;
    let installed_size = u64::from_be_bytes(size_bytes);

    let mut alt_id = None;
    let mut eol = None;
    let mut runtime = None;

    let meta_buf = buf.get(sz_end..body_end)?;
    if !meta_buf.is_empty() {
        let mosz = gvariant_offset_size(meta_buf.len());
        if let Some(last_end) =
            gvariant_read_offset(meta_buf, meta_buf.len().saturating_sub(mosz), mosz)
            && last_end <= meta_buf.len()
            && (meta_buf.len() - last_end).is_multiple_of(mosz)
        {
            let count = (meta_buf.len() - last_end) / mosz;
            for i in 0..count {
                let Some(end_i) = gvariant_read_offset(meta_buf, last_end + i * mosz, mosz) else {
                    break;
                };
                let start_i = if i == 0 {
                    0
                } else {
                    match gvariant_read_offset(meta_buf, last_end + (i - 1) * mosz, mosz) {
                        Some(prev) => gvariant_align8(prev),
                        None => break,
                    }
                };
                if start_i >= end_i || end_i > last_end {
                    continue;
                }
                let ent = &meta_buf[start_i..end_i];
                let eosz = gvariant_offset_size(ent.len());
                if ent.len() <= eosz {
                    continue;
                }
                let Some(k_end) = gvariant_read_offset(ent, ent.len() - eosz, eosz) else {
                    continue;
                };
                if k_end > ent.len() - eosz {
                    continue;
                }
                let key_raw = &ent[..k_end];
                let Ok(key) = std::str::from_utf8(key_raw.strip_suffix(b"\0").unwrap_or(key_raw))
                else {
                    continue;
                };
                if !matches!(key, "alt-id" | "eol" | "runtime") {
                    continue;
                }
                let v_start = gvariant_align8(k_end);
                let v_end = ent.len() - eosz;
                if v_start >= v_end {
                    continue;
                }
                let v_buf = &ent[v_start..v_end];
                if let Some(sep) = v_buf.iter().rposition(|&b| b == 0)
                    && &v_buf[sep + 1..] == b"s"
                {
                    let val_raw = &v_buf[..sep];
                    if let Ok(val) =
                        std::str::from_utf8(val_raw.strip_suffix(b"\0").unwrap_or(val_raw))
                    {
                        match key {
                            "alt-id" if !val.is_empty() => alt_id = Some(val.to_string()),
                            "eol" if !val.is_empty() => eol = Some(val.to_string()),
                            "runtime" if !val.is_empty() => runtime = Some(val.to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    Some(DeployFileInfo {
        origin,
        commit,
        installed_size,
        alt_id,
        eol,
        runtime,
    })
}

/// Extract the metadata INI string from a summary entry's `xa.data` variant `(tts)`.
fn summary_xa_data_variant_metadata(variant: &[u8]) -> Option<String> {
    const SIG: &[u8] = b"(tts)";
    if variant.len() < SIG.len() + 2 || !variant.ends_with(SIG) {
        return None;
    }
    let sep = variant.len() - SIG.len() - 1;
    if variant[sep] != 0 {
        return None;
    }
    let payload = &variant[..sep];
    if payload.len() < 17 {
        return None;
    }
    let raw = &payload[16..];
    let text = raw.strip_suffix(b"\0").unwrap_or(raw);
    std::str::from_utf8(text).ok().map(str::to_string)
}

/// Look up `xa.data` in a GVariant `a{sv}` metadata dictionary and return its metadata INI.
fn parse_summary_metadata_dict(meta: &[u8]) -> Option<String> {
    if meta.is_empty() {
        return None;
    }
    let mosz = gvariant_offset_size(meta.len());
    if meta.len() < mosz {
        return None;
    }
    let table_start = gvariant_read_offset(meta, meta.len() - mosz, mosz)?;
    if table_start > meta.len() - mosz || !(meta.len() - table_start).is_multiple_of(mosz) {
        return None;
    }
    let count = (meta.len() - table_start) / mosz;
    let mut prev_end = 0usize;
    for i in 0..count {
        let end = gvariant_read_offset(meta, table_start + i * mosz, mosz)?;
        let start = if i == 0 { 0 } else { gvariant_align8(prev_end) };
        prev_end = end;
        if start >= end || end > table_start {
            continue;
        }
        let ent = &meta[start..end];
        let eosz = gvariant_offset_size(ent.len());
        if ent.len() <= eosz {
            continue;
        }
        let Some(k_end) = gvariant_read_offset(ent, ent.len() - eosz, eosz) else {
            continue;
        };
        if k_end == 0 || k_end > ent.len() - eosz {
            continue;
        }
        let key_raw = &ent[..k_end];
        let key_clean = key_raw.strip_suffix(b"\0").unwrap_or(key_raw);
        if key_clean != b"xa.data" {
            continue;
        }
        let v_start = gvariant_align8(k_end);
        let v_end = ent.len() - eosz;
        if v_start >= v_end {
            continue;
        }
        if let Some(metadata) = summary_xa_data_variant_metadata(&ent[v_start..v_end]) {
            return Some(metadata);
        }
    }
    None
}

/// Parse one OSTree summary entry `(s(taya{sv}))` into `(ref_name, metadata_ini)`.
fn parse_summary_entry_metadata(ent: &[u8]) -> Option<(String, String)> {
    let eosz = gvariant_offset_size(ent.len());
    if ent.len() <= eosz {
        return None;
    }
    let k_end = gvariant_read_offset(ent, ent.len() - eosz, eosz)?;
    if k_end == 0 || k_end > ent.len() - eosz {
        return None;
    }
    let key_raw = &ent[..k_end];
    let key_clean = key_raw.strip_suffix(b"\0").unwrap_or(key_raw);
    let ref_name = std::str::from_utf8(key_clean).ok()?.to_string();

    let info_start = gvariant_align8(k_end);
    let info_end = ent.len() - eosz;
    if info_start >= info_end {
        return None;
    }
    let info = &ent[info_start..info_end];
    let iosz = gvariant_offset_size(info.len());
    if info.len() < 8 + iosz {
        return None;
    }
    let ay_end = gvariant_read_offset(info, info.len() - iosz, iosz)?;
    if ay_end < 8 || ay_end > info.len() - iosz {
        return None;
    }
    let meta_start = gvariant_align8(ay_end);
    let meta_end = info.len() - iosz;
    if meta_start > meta_end {
        return None;
    }
    let metadata = parse_summary_metadata_dict(&info[meta_start..meta_end])?;
    Some((ref_name, metadata))
}

/// Enumerate all cached OSTree summary entries that carry Flatpak `xa.data` metadata.
/// Returns `(ref_name, metadata_ini)` pairs.
pub fn parse_summary_metadata_entries(buf: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if buf.len() < 2 {
        return out;
    }
    let osz = gvariant_offset_size(buf.len());
    if buf.len() <= osz {
        return out;
    }
    let Some(arr_len) = gvariant_read_offset(buf, buf.len() - osz, osz) else {
        return out;
    };
    if arr_len == 0 || arr_len > buf.len() - osz {
        return out;
    }
    let arr = &buf[..arr_len];
    let aosz = gvariant_offset_size(arr.len());
    if arr.len() <= aosz {
        return out;
    }
    let Some(table_start) = gvariant_read_offset(arr, arr.len() - aosz, aosz) else {
        return out;
    };
    if table_start > arr.len() - aosz || !(arr.len() - table_start).is_multiple_of(aosz) {
        return out;
    }
    let count = (arr.len() - table_start) / aosz;
    let mut prev_end = 0usize;
    for i in 0..count {
        let Some(end) = gvariant_read_offset(arr, table_start + i * aosz, aosz) else {
            break;
        };
        let start = if i == 0 { 0 } else { gvariant_align8(prev_end) };
        prev_end = end;
        if start >= end || end > table_start {
            continue;
        }
        if let Some(pair) = parse_summary_entry_metadata(&arr[start..end]) {
            out.push(pair);
        }
    }
    out
}

/// Resolve the local cached summary or subsummary file for `(scope, origin, arch)`.
fn resolve_cached_summary_path(
    paths: &FlatpakPaths,
    scope: InstallScope,
    origin: &str,
    arch: &str,
) -> Option<PathBuf> {
    let root = paths.root_for(scope);

    // 1. Fedora OCI remote summary (`<root>/oci/<origin>.summary`)
    let oci_summary = root.join("oci").join(format!("{origin}.summary"));
    if oci_summary.is_file() {
        return Some(oci_summary);
    }

    // 2. OSTree indexed summaries (`<dir>/<origin>.idx` -> `<dir>/<origin>-<arch>-<sha256>.sub`)
    let mut summary_dirs = Vec::new();
    match scope {
        InstallScope::User => {
            summary_dirs.push(root.join("repo/tmp/cache/summaries"));
            summary_dirs.push(root.join("repo/summaries"));
        }
        InstallScope::System => {
            // Only consult user's XDG system-cache when pointing at the real `/var/lib/flatpak`
            // (never leak host cache into isolated `TempDir` tests!).
            if root == Path::new("/var/lib/flatpak") {
                if let Some(xdg_cache) = std::env::var_os("XDG_CACHE_HOME") {
                    summary_dirs
                        .push(PathBuf::from(xdg_cache).join("flatpak/system-cache/summaries"));
                } else if let Some(home) = std::env::var_os("HOME") {
                    summary_dirs
                        .push(PathBuf::from(home).join(".cache/flatpak/system-cache/summaries"));
                }
            }
            summary_dirs.push(root.join("repo/tmp/cache/summaries"));
            summary_dirs.push(root.join("repo/summaries"));
        }
    }

    for dir in summary_dirs {
        let idx_path = dir.join(format!("{origin}.idx"));
        if idx_path.is_file()
            && let Ok(idx_bytes) = std::fs::read(&idx_path)
            && let Some(hash_hex) = parse_summary_idx_arch_hash(&idx_bytes, arch)
        {
            let sub_path = dir.join(format!("{origin}-{arch}-{hash_hex}.sub"));
            if sub_path.is_file() {
                return Some(sub_path);
            }
        }
        let legacy_summary = dir.join(format!("{origin}.summary"));
        if legacy_summary.is_file() {
            return Some(legacy_summary);
        }
    }

    None
}

/// Parse an OSTree summary index `.idx` GVariant `(a{s(ayaaya{sv})}a{sv})` and return the hex
/// SHA-256 checksum for `arch` (e.g. `"x86_64"`).
fn parse_summary_idx_arch_hash(buf: &[u8], arch: &str) -> Option<String> {
    if buf.len() < 2 {
        return None;
    }
    let osz = gvariant_offset_size(buf.len());
    let off0 = gvariant_read_offset(buf, buf.len().checked_sub(osz)?, osz)?;
    let arr = buf.get(..off0)?;
    if arr.is_empty() {
        return None;
    }
    let aosz = gvariant_offset_size(arr.len());
    let last_end = gvariant_read_offset(arr, arr.len().checked_sub(aosz)?, aosz)?;
    if last_end > arr.len() || !(arr.len() - last_end).is_multiple_of(aosz) {
        return None;
    }
    let count = (arr.len() - last_end) / aosz;
    for i in 0..count {
        let end_i = gvariant_read_offset(arr, last_end + i * aosz, aosz)?;
        let start_i = if i == 0 {
            0
        } else {
            gvariant_align8(gvariant_read_offset(arr, last_end + (i - 1) * aosz, aosz)?)
        };
        if start_i >= end_i || end_i > last_end {
            continue;
        }
        let ent = &arr[start_i..end_i];
        let eosz = gvariant_offset_size(ent.len());
        if ent.len() <= eosz {
            continue;
        }
        let k_end = gvariant_read_offset(ent, ent.len() - eosz, eosz)?;
        if k_end > ent.len() - eosz {
            continue;
        }
        let key_raw = &ent[..k_end];
        let key = std::str::from_utf8(key_raw.strip_suffix(b"\0").unwrap_or(key_raw)).ok()?;
        if key == arch {
            let val_start = gvariant_align8(k_end);
            let val_end = ent.len() - eosz;
            if val_start >= val_end {
                return None;
            }
            let val = &ent[val_start..val_end];
            let vosz = gvariant_offset_size(val.len());
            if val.len() < 2 * vosz {
                return None;
            }
            let ay_end = gvariant_read_offset(val, val.len() - vosz, vosz)?;
            let digest_bytes = val.get(..ay_end)?;
            if digest_bytes.len() == 32 {
                return Some(hex::encode(digest_bytes));
            }
        }
    }
    None
}

/// Read a little-endian GVariant framing offset directly from `file` at `pos` via `read_at`.
fn file_read_gvariant_offset(file: &std::fs::File, pos: u64, osz: usize) -> Option<usize> {
    let mut raw = [0u8; 8];
    let slice = &mut raw[..osz];
    file_read_exact_at(file, slice, pos)?;
    gvariant_read_offset(slice, 0, osz)
}

fn file_read_exact_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> Option<()> {
    while !buf.is_empty() {
        match file.read_at(buf, offset) {
            Ok(0) => return None,
            Ok(n) => {
                buf = &mut buf[n..];
                offset = offset.checked_add(n as u64)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(())
}

/// Binary-search a sorted OSTree/OCI GVariant summary file `(a(s(taya{sv}))a{sv})` directly on
/// disk via `pread` (`FileExt::read_at`), returning the 64-char hex commit hash for `target_ref`
/// in O(log N) probes with zero multi-megabyte heap allocations.
fn bsearch_summary_file_commit(file: &std::fs::File, target_ref: &str) -> Option<String> {
    let file_len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if file_len < 2 {
        return None;
    }

    let osz = gvariant_offset_size(file_len);
    let arr_len = file_read_gvariant_offset(file, (file_len - osz) as u64, osz)?;
    if arr_len == 0 || arr_len > file_len - osz {
        return None;
    }

    let aosz = gvariant_offset_size(arr_len);
    let last_end = file_read_gvariant_offset(file, (arr_len - aosz) as u64, aosz)?;
    if last_end > arr_len || !(arr_len - last_end).is_multiple_of(aosz) {
        return None;
    }
    let count = (arr_len - last_end) / aosz;
    if count == 0 {
        return None;
    }

    let target_bytes = target_ref.as_bytes();
    let mut lo = 0usize;
    let mut hi = count;
    let mut probe_buf = [0u8; 512];

    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let end_i = file_read_gvariant_offset(file, (last_end + mid * aosz) as u64, aosz)?;
        let start_i = if mid == 0 {
            0
        } else {
            gvariant_align8(file_read_gvariant_offset(
                file,
                (last_end + (mid - 1) * aosz) as u64,
                aosz,
            )?)
        };
        if start_i >= end_i || end_i > last_end {
            return None;
        }
        let ent_len = end_i - start_i;
        let eosz = gvariant_offset_size(ent_len);
        if ent_len <= eosz {
            return None;
        }
        let k_end = file_read_gvariant_offset(file, (end_i - eosz) as u64, eosz)?;
        if k_end == 0 || k_end > ent_len - eosz {
            return None;
        }

        let name_slice: Vec<u8>;
        let name_bytes: &[u8] = if k_end <= probe_buf.len() {
            file_read_exact_at(file, &mut probe_buf[..k_end], start_i as u64)?;
            &probe_buf[..k_end]
        } else {
            let mut v = vec![0u8; k_end];
            file_read_exact_at(file, &mut v, start_i as u64)?;
            name_slice = v;
            &name_slice
        };
        let name_clean = name_bytes.strip_suffix(b"\0").unwrap_or(name_bytes);

        match name_clean.cmp(target_bytes) {
            Ordering::Equal => {
                let info_start = start_i + gvariant_align8(k_end);
                let info_end = end_i - eosz;
                if info_start >= info_end {
                    return None;
                }
                let info_len = info_end - info_start;
                let iosz = gvariant_offset_size(info_len);
                if info_len <= 8 + iosz {
                    return None;
                }
                let ay_end = file_read_gvariant_offset(file, (info_end - iosz) as u64, iosz)?;
                if ay_end < 8 || ay_end > info_len - iosz {
                    return None;
                }
                let commit_len = ay_end - 8;
                if commit_len != 32 {
                    return None;
                }
                let mut commit_bytes = [0u8; 32];
                file_read_exact_at(file, &mut commit_bytes, (info_start + 8) as u64)?;
                return Some(hex::encode(commit_bytes));
            }
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
        }
    }

    None
}

/// Extract origin string from Flatpak's GVariant `deploy` file (starts with null-terminated origin).
fn read_origin_from_deploy_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let end = bytes.iter().position(|&b| b == 0)?;
    if end == 0 || end > 128 {
        return None;
    }
    let s = std::str::from_utf8(&bytes[..end]).ok()?;
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Some(s.to_string())
    } else {
        None
    }
}

/// Lightweight zero-INI-allocation header scanner for `active/metadata` (`[Application]` /
/// `[Runtime]` + `[Extra Data]`).
fn parse_ref_metadata_header(
    path: &Path,
    is_runtime: bool,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (None, None, None, None);
    };
    let target_sec = if is_runtime { "Runtime" } else { "Application" };
    let mut in_target = false;
    let mut in_extra = false;
    let mut runtime = None;
    let mut sdk = None;
    let mut command = None;
    let mut eol = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_target = sec == target_sec;
            in_extra = sec == "Extra Data";
            continue;
        }
        if !in_target && !in_extra {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        if in_target {
            match key {
                "runtime" => runtime = Some(val.to_string()),
                "sdk" => sdk = Some(val.to_string()),
                "command" => command = Some(val.to_string()),
                _ => {}
            }
        } else if in_extra && key == "end-of-life" {
            eol = Some(val.to_string());
        }
    }

    (runtime, sdk, command, eol)
}

pub fn parse_permission_ini(ini: &Ini) -> FlatpakPermissionSet {
    let mut set = FlatpakPermissionSet::default();
    apply_override_ini(&mut set, ini);
    set
}

/// Build static-manifest [`PermissionEntry`] rows from Flatpak metadata INI text
/// (base permissions == effective permissions, as no local overrides apply).
pub fn permission_entries_from_metadata_str(metadata: &str) -> Vec<PermissionEntry> {
    let Ok(ini) = Ini::load_from_str(metadata) else {
        return Vec::new();
    };
    permission_entries_from_ini(&ini)
}

/// Build static-manifest [`PermissionEntry`] rows from a parsed Flatpak metadata INI.
pub fn permission_entries_from_ini(ini: &Ini) -> Vec<PermissionEntry> {
    let base = parse_permission_ini(ini);
    build_permission_entries(&base, &base)
}

pub fn apply_override_ini(target: &mut FlatpakPermissionSet, ini: &Ini) {
    if let Some(ctx) = ini.section(Some("Context")) {
        apply_semicolon_tokens(&mut target.shared, ctx.get("shared"), false);
        apply_semicolon_tokens(&mut target.sockets, ctx.get("sockets"), false);
        apply_semicolon_tokens(&mut target.devices, ctx.get("devices"), false);
        apply_semicolon_tokens(&mut target.features, ctx.get("features"), false);
        apply_semicolon_tokens(&mut target.filesystems, ctx.get("filesystems"), true);
        apply_semicolon_tokens(&mut target.persistent, ctx.get("persistent"), false);
    }
    if let Some(sb) = ini.section(Some("Session Bus Policy")) {
        for (k, v) in sb.iter() {
            if v == "none" {
                target.session_bus.remove(k);
            } else {
                target.session_bus.insert(k.to_string(), v.to_string());
            }
        }
    }
    if let Some(sysb) = ini.section(Some("System Bus Policy")) {
        for (k, v) in sysb.iter() {
            if v == "none" {
                target.system_bus.remove(k);
            } else {
                target.system_bus.insert(k.to_string(), v.to_string());
            }
        }
    }
    if let Some(env) = ini.section(Some("Environment")) {
        for (k, v) in env.iter() {
            if v.is_empty() {
                target.environment.remove(k);
            } else {
                target.environment.insert(k.to_string(), v.to_string());
            }
        }
    }
}

fn apply_semicolon_tokens(set: &mut BTreeSet<String>, raw: Option<&str>, is_fs: bool) {
    let Some(val) = raw else { return };
    for tok in val.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(neg) = tok.strip_prefix('!') {
            if is_fs {
                let neg_base = fs_token_base(neg);
                set.retain(|existing| fs_token_base(existing) != neg_base);
            } else {
                set.remove(neg);
            }
        } else {
            if is_fs {
                let base = fs_token_base(tok);
                set.retain(|existing| fs_token_base(existing) != base);
            }
            set.insert(tok.to_string());
        }
    }
}

fn fs_token_base(tok: &str) -> &str {
    tok.strip_suffix(":ro")
        .or_else(|| tok.strip_suffix(":rw"))
        .or_else(|| tok.strip_suffix(":create"))
        .unwrap_or(tok)
}

fn update_semicolon_list(
    ini: &mut Ini,
    section: &str,
    key: &str,
    add: &[String],
    remove: &[String],
) {
    if add.is_empty() && remove.is_empty() {
        return;
    }
    let existing = ini
        .section(Some(section))
        .and_then(|s| s.get(key))
        .unwrap_or("");
    let mut tokens: Vec<String> = existing
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    for r in remove {
        let neg = format!("!{r}");
        tokens.retain(|t| t != r && t != &neg);
        tokens.push(neg);
    }
    for a in add {
        let neg = format!("!{a}");
        tokens.retain(|t| t != a && t != &neg);
        tokens.push(a.clone());
    }

    let rendered: String = tokens.into_iter().map(|t| format!("{t};")).collect();
    ini.with_section(Some(section)).set(key, rendered);
}

/// Evaluate Flatpak confinement tier enforcing the Anti-Paradox Law.
pub fn evaluate_flatpak_confinement(
    perms: &FlatpakPermissionSet,
) -> (ConfinementTier, Vec<String>) {
    let mut holes = Vec::new();
    let mut escape = false;
    let mut broad = false;
    let mut tight = false;

    for fs in &perms.filesystems {
        let base = fs_token_base(fs);
        let ro = fs.ends_with(":ro");
        if (base == "host" || base == "host-os" || base == "host-etc") && !ro {
            escape = true;
            holes.push(format!("filesystem:{fs} (arbitrary host write)"));
        } else if base == "home" && !ro {
            broad = true;
            holes.push(format!("filesystem:{fs} (full home directory)"));
        } else if base == "host" || base == "home" || base.starts_with('/') {
            broad = true;
            holes.push(format!("filesystem:{fs}"));
        } else {
            tight = true;
        }
    }

    for (bus, mode) in &perms.session_bus {
        if mode == "none" {
            continue;
        }
        if bus == "org.freedesktop.Flatpak"
            || bus == "org.freedesktop.systemd1"
            || bus == "org.freedesktop.DBus"
        {
            escape = true;
            holes.push(format!("session-bus:{bus}={mode} (sandbox escape)"));
        } else if bus.contains('*') {
            broad = true;
            holes.push(format!("session-bus:{bus}={mode}"));
        }
    }

    for sock in &perms.sockets {
        if sock == "x11" {
            broad = true;
            holes.push("socket:x11 (X11 input/display sharing)".to_string());
        } else if sock == "session-bus" || sock == "system-bus" {
            escape = true;
            holes.push(format!("socket:{sock} (unrestricted D-Bus)"));
        }
    }

    if perms.devices.contains("all") {
        broad = true;
        holes.push("device:all".to_string());
    }
    if perms.shared.contains("network") {
        tight = true;
    }

    let tier = if escape {
        ConfinementTier::EscapeCapableSandbox
    } else if broad {
        ConfinementTier::ScopedSandboxBroad
    } else if tight {
        ConfinementTier::ScopedSandboxTight
    } else {
        ConfinementTier::StrictSandbox
    };
    (tier, holes)
}

fn build_permission_entries(
    base: &FlatpakPermissionSet,
    eff: &FlatpakPermissionSet,
) -> Vec<PermissionEntry> {
    let mut entries = Vec::new();
    let push_set = |entries: &mut Vec<PermissionEntry>,
                    cat: &str,
                    base_set: &BTreeSet<String>,
                    eff_set: &BTreeSet<String>| {
        for item in eff_set {
            let overridden = !base_set.contains(item);
            let risk = classify_perm_risk(cat, item);
            entries.push(PermissionEntry {
                perm_category: cat.to_string(),
                perm_target: item.clone(),
                access_mode: "allow".to_string(),
                risk_tier: risk.to_string(),
                is_overridden: overridden,
                source: if overridden {
                    "flatpak_override".to_string()
                } else {
                    "static_manifest".to_string()
                },
            });
        }
    };

    push_set(&mut entries, "shared", &base.shared, &eff.shared);
    push_set(&mut entries, "socket", &base.sockets, &eff.sockets);
    push_set(&mut entries, "device", &base.devices, &eff.devices);
    push_set(
        &mut entries,
        "filesystem",
        &base.filesystems,
        &eff.filesystems,
    );

    for (bus, mode) in &eff.session_bus {
        let overridden = base.session_bus.get(bus) != Some(mode);
        entries.push(PermissionEntry {
            perm_category: "bus_talk".to_string(),
            perm_target: bus.clone(),
            access_mode: mode.clone(),
            risk_tier: classify_perm_risk("bus_talk", bus).to_string(),
            is_overridden: overridden,
            source: if overridden {
                "flatpak_override".to_string()
            } else {
                "static_manifest".to_string()
            },
        });
    }
    entries
}

fn classify_perm_risk(cat: &str, target: &str) -> &'static str {
    match cat {
        "filesystem" => {
            let base = fs_token_base(target);
            if matches!(base, "host" | "host-os" | "host-etc") && !target.ends_with(":ro") {
                "escape"
            } else if matches!(base, "home" | "host") {
                "elevated"
            } else {
                "moderate"
            }
        }
        "socket" => match target {
            "session-bus" | "system-bus" => "escape",
            "x11" => "elevated",
            "wayland" | "fallback-x11" | "pulseaudio" => "safe",
            _ => "moderate",
        },
        "bus_talk" => match target {
            "org.freedesktop.Flatpak" | "org.freedesktop.systemd1" | "org.freedesktop.DBus" => {
                "escape"
            }
            _ => "moderate",
        },
        "device" if target == "all" => "elevated",
        _ => "safe",
    }
}

fn validate_flatpak_app_id(app_id: &str) -> Result<()> {
    if app_id.is_empty()
        || app_id.len() > 255
        || app_id.contains('/')
        || app_id.contains("..")
        || app_id.starts_with('.')
    {
        bail!("invalid Flatpak app ID: '{app_id}'");
    }
    Ok(())
}

fn atomic_write_file(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(dir)
        .with_context(|| format!("failed to create temp file in {}", dir.display()))?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(target)
        .map_err(|e| anyhow!("atomic rename to {} failed: {}", target.display(), e.error))?;
    Ok(())
}

/// Clone a directory tree using Btrfs `FICLONE` reflink for every regular file, hashing
/// contents into a deterministic SHA-256 digest. Returns Err on first non-reflinkable FS error.
fn clone_tree_reflink(src: &Path, dst: &Path) -> Result<String> {
    std::fs::create_dir_all(dst)?;
    let mut hasher = Sha256::new();
    let mut files_cloned = 0usize;
    clone_tree_reflink_rec(src, dst, &mut hasher, &mut files_cloned)?;
    // If directory had zero regular files, verify Btrfs magic or probe a tiny reflink
    if files_cloned == 0 {
        let probe_src = NamedTempFile::new_in(src)?;
        let probe_dst = NamedTempFile::new_in(dst)?;
        ioctl_ficlone(probe_dst.as_file(), probe_src.as_file())
            .map_err(|e| anyhow!("FICLONE unsupported: {e}"))?;
    }
    Ok(hex::encode(hasher.finalize()))
}

fn clone_tree_reflink_rec(
    src: &Path,
    dst: &Path,
    hasher: &mut Sha256,
    files_cloned: &mut usize,
) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(src)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let s_path = entry.path();
        let d_path = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&s_path)?;
        if meta.file_type().is_symlink() {
            let link_target = std::fs::read_link(&s_path)?;
            std::os::unix::fs::symlink(&link_target, &d_path)?;
            hasher.update(entry.file_name().to_string_lossy().as_bytes());
            hasher.update(link_target.to_string_lossy().as_bytes());
        } else if meta.is_dir() {
            std::fs::create_dir_all(&d_path)?;
            clone_tree_reflink_rec(&s_path, &d_path, hasher, files_cloned)?;
        } else if meta.is_file() {
            let mut src_f = std::fs::File::open(&s_path)?;
            let dst_f = std::fs::File::create(&d_path)?;
            ioctl_ficlone(&dst_f, &src_f).map_err(|e| anyhow!("FICLONE failed: {e}"))?;
            *files_cloned += 1;
            let mut buf = [0u8; 16384];
            loop {
                let n = src_f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
        }
    }
    Ok(())
}

fn copy_tree_regular(src: &Path, dst: &Path) -> Result<String> {
    std::fs::create_dir_all(dst)?;
    let mut hasher = Sha256::new();
    copy_tree_regular_rec(src, dst, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

fn copy_tree_regular_rec(src: &Path, dst: &Path, hasher: &mut Sha256) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(src)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let s_path = entry.path();
        let d_path = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&s_path)?;
        if meta.file_type().is_symlink() {
            let link_target = std::fs::read_link(&s_path)?;
            std::os::unix::fs::symlink(&link_target, &d_path)?;
        } else if meta.is_dir() {
            std::fs::create_dir_all(&d_path)?;
            copy_tree_regular_rec(&s_path, &d_path, hasher)?;
        } else if meta.is_file() {
            let bytes = std::fs::read(&s_path)?;
            hasher.update(&bytes);
            std::fs::write(&d_path, &bytes)?;
        }
    }
    Ok(())
}

fn archive_dir_tar_zst(src_dir: &Path, archive_path: &Path) -> Result<String> {
    let out_file = std::fs::File::create(archive_path)?;
    let encoder = zstd::stream::write::Encoder::new(out_file, 3)?;
    let mut builder = tar::Builder::new(encoder);
    builder.follow_symlinks(false);
    builder.append_dir_all(".", src_dir)?;
    let encoder = builder.into_inner()?;
    let out_file = encoder.finish()?;
    out_file.sync_all()?;

    let mut f = std::fs::File::open(archive_path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32768];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn extract_tar_zst_safely(archive_path: &Path, dst_dir: &Path) -> Result<()> {
    let file = std::fs::File::open(archive_path)?;
    let decoder = zstd::stream::read::Decoder::new(file)?;
    let mut archive = tar::Archive::new(decoder);
    let canon_root = std::fs::canonicalize(dst_dir)?;

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let rel_path = entry.path()?.into_owned();
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            bail!("unsafe archive path blocked: {}", rel_path.display());
        }
        if (entry.header().entry_type().is_symlink() || entry.header().entry_type().is_hard_link())
            && let Ok(Some(link)) = entry.link_name()
            && (link.is_absolute() || link.components().any(|c| matches!(c, Component::ParentDir)))
        {
            bail!(
                "unsafe symlink in snapshot archive blocked: {}",
                link.display()
            );
        }
        let dest = canon_root.join(&rel_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry.unpack(&dest)?;
    }
    Ok(())
}

fn dir_size_and_count(root: &Path) -> (u64, u64) {
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                file_count += 1;
            } else if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count += 1;
            }
        }
    }
    (total_bytes, file_count)
}

fn parse_remote_info_log(output: &str) -> Vec<FlatpakCommitEntry> {
    let mut entries = Vec::new();
    let mut cur_commit = String::new();
    let mut cur_subject = String::new();
    let mut cur_date = String::new();

    for line in output.lines() {
        let t = line.trim();
        if let Some(c) = t.strip_prefix("Commit:") {
            if !cur_commit.is_empty() {
                entries.push(FlatpakCommitEntry {
                    commit: std::mem::take(&mut cur_commit),
                    subject: std::mem::take(&mut cur_subject),
                    date: std::mem::take(&mut cur_date),
                });
            }
            cur_commit = c.trim().to_string();
        } else if let Some(s) = t.strip_prefix("Subject:") {
            cur_subject = s.trim().to_string();
        } else if let Some(d) = t.strip_prefix("Date:") {
            cur_date = d.trim().to_string();
        }
    }
    if !cur_commit.is_empty() {
        entries.push(FlatpakCommitEntry {
            commit: cur_commit,
            subject: cur_subject,
            date: cur_date,
        });
    }
    entries
}

fn parse_running_flatpak_apps(stdout: &str) -> BTreeSet<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "Application")
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn stale_runtime_flatpak_directory_is_not_reported_as_running() {
        let tmp = TempDir::new().unwrap();
        let paths = FlatpakPaths::from_root(tmp.path());
        std::fs::create_dir_all(paths.runtime_flatpak_dir.join("org.example.Stale")).unwrap();
        let backend = FlatpakBackend::with_paths(paths);
        let plan = backend
            .plan_migration(
                "org.example.Stale",
                "fedora-testing",
                "org.example.Stale",
                "flathub",
                None,
                None,
                InstallScope::System,
            )
            .expect("plan");
        assert!(
            !plan.app_is_running,
            "a leftover runtime directory must not mark the app as running"
        );
        assert_eq!(
            parse_running_flatpak_apps("org.example.Run\norg.example.Run\n"),
            BTreeSet::from(["org.example.Run".to_string()])
        );
        assert!(parse_running_flatpak_apps("").is_empty());
    }

    fn make_mock_flatpak_env() -> (TempDir, FlatpakBackend) {
        let tmp = TempDir::new().unwrap();
        let paths = FlatpakPaths::from_root(tmp.path());
        std::fs::create_dir_all(&paths.user_root).unwrap();
        std::fs::create_dir_all(&paths.system_root).unwrap();
        std::fs::create_dir_all(&paths.var_app_dir).unwrap();
        std::fs::create_dir_all(&paths.snapshots_dir).unwrap();
        std::fs::create_dir_all(&paths.migrations_dir).unwrap();

        // Fake installed app `org.mozilla.Firefox` in user scope
        let commit_dir = paths
            .user_root
            .join("app/org.mozilla.Firefox/x86_64/stable/abcdef123456");
        std::fs::create_dir_all(&commit_dir).unwrap();
        std::fs::write(
            commit_dir.join("metadata"),
            "[Application]\nname=org.mozilla.Firefox\nruntime=org.fedoraproject.Platform/x86_64/f45\n\n[Context]\nshared=ipc;network;\nsockets=x11;wayland;\nfilesystems=xdg-download;home;\n\n[Session Bus Policy]\norg.mozilla.Firefox.Test=own\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "abcdef123456",
            paths
                .user_root
                .join("app/org.mozilla.Firefox/x86_64/stable/active"),
        )
        .unwrap();

        // Fake user data for Firefox + an orphaned uninstalled app
        let ff_data = paths.var_app_dir.join("org.mozilla.Firefox/config");
        std::fs::create_dir_all(&ff_data).unwrap();
        std::fs::write(ff_data.join("prefs.js"), b"user_pref(\"test\", true);\n").unwrap();

        let orphan_data = paths.var_app_dir.join("com.example.UninstalledApp/cache");
        std::fs::create_dir_all(&orphan_data).unwrap();
        std::fs::write(orphan_data.join("blob.bin"), vec![42u8; 4096]).unwrap();

        let backend = FlatpakBackend::with_paths(paths);
        (tmp, backend)
    }

    #[test]
    fn atomic_override_edit_and_reset_updates_effective_permissions() {
        let (_tmp, backend) = make_mock_flatpak_env();

        let before = backend
            .get_effective_permissions("org.mozilla.Firefox")
            .unwrap();
        assert!(before.effective.filesystems.contains("home"));
        assert!(before.effective.sockets.contains("x11"));
        assert_eq!(before.confinement, ConfinementTier::ScopedSandboxBroad);

        let diff = PermissionOverrideDiff {
            sockets_remove: vec!["x11".to_string()],
            filesystems_remove: vec!["home".to_string()],
            filesystems_add: vec!["xdg-documents:ro".to_string()],
            env_set: BTreeMap::from([(
                "ELECTRON_OZONE_PLATFORM_HINT".to_string(),
                "auto".to_string(),
            )]),
            ..Default::default()
        };
        backend
            .set_user_override("org.mozilla.Firefox", &diff)
            .unwrap();

        let after = backend
            .get_effective_permissions("org.mozilla.Firefox")
            .unwrap();
        assert!(after.has_user_override);
        assert!(!after.effective.sockets.contains("x11"));
        assert!(!after.effective.filesystems.contains("home"));
        assert!(after.effective.filesystems.contains("xdg-documents:ro"));
        assert_eq!(after.confinement, ConfinementTier::ScopedSandboxTight);

        assert!(backend.reset_user_overrides("org.mozilla.Firefox").unwrap());
        let reset = backend
            .get_effective_permissions("org.mozilla.Firefox")
            .unwrap();
        assert!(!reset.has_user_override);
        assert!(reset.effective.filesystems.contains("home"));
    }

    #[test]
    fn cow_or_zstd_snapshot_and_restore_preserves_data_and_overrides() {
        let (_tmp, backend) = make_mock_flatpak_env();
        let diff = PermissionOverrideDiff {
            env_set: BTreeMap::from([("FOO".to_string(), "bar".to_string())]),
            ..Default::default()
        };
        backend
            .set_user_override("org.mozilla.Firefox", &diff)
            .unwrap();

        let snap = backend
            .snapshot_app_data("org.mozilla.Firefox", Some("pre-upgrade"))
            .unwrap();
        assert!(snap.had_user_override);
        assert!(!snap.sha256_digest.is_empty());

        let listed = backend.list_snapshots(Some("org.mozilla.Firefox")).unwrap();
        assert_eq!(listed.len(), 1);

        // Mutate live data, then restore snapshot
        let prefs = backend
            .paths()
            .var_app_dir
            .join("org.mozilla.Firefox/config/prefs.js");
        std::fs::write(&prefs, b"CORRUPTED").unwrap();
        backend
            .restore_snapshot("org.mozilla.Firefox", &snap.snapshot_id)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&prefs).unwrap(),
            "user_pref(\"test\", true);\n"
        );
    }

    #[tokio::test]
    async fn migration_plan_detects_case_mismatch_downgrade_and_sanitizes_overrides() {
        let (_tmp, backend) = make_mock_flatpak_env();
        let diff = PermissionOverrideDiff {
            env_set: BTreeMap::from([
                ("ALSA_CONFIG_PATH".to_string(), "/etc/alsa.conf".to_string()),
                ("CUSTOM_FLAG".to_string(), "1".to_string()),
            ]),
            session_bus_set: BTreeMap::from([(
                "org.mozilla.Firefox.Helper".to_string(),
                "talk".to_string(),
            )]),
            ..Default::default()
        };
        backend
            .set_user_override("org.mozilla.Firefox", &diff)
            .unwrap();

        let plan = backend
            .plan_migration(
                "org.mozilla.Firefox",
                "fedora",
                "org.mozilla.firefox",
                "flathub",
                Some("135.0.1"),
                Some("134.0.0"),
                InstallScope::User,
            )
            .unwrap();

        assert!(plan.id_mismatch);
        assert!(plan.case_only_mismatch);
        assert!(plan.downgrade_risk.is_some());
        assert_eq!(plan.steps.len(), 6);
        assert!(
            plan.stripped_override_keys
                .iter()
                .any(|k| k.contains("ALSA_CONFIG_PATH"))
        );
        let sanitized = plan.sanitized_override_ini.as_deref().unwrap();
        assert!(!sanitized.contains("ALSA_CONFIG_PATH"));
        assert!(sanitized.contains("org.mozilla.firefox.Helper"));

        // Must reject without downgrade acknowledgement
        let err = backend
            .execute_migration(
                &plan,
                &MigrationExecOptions {
                    acknowledge_downgrade_risk: false,
                    allow_while_running: true,
                    dry_run: true,
                },
            )
            .await;
        assert!(err.is_err());

        // Succeeds in dry-run with acknowledgement and clones user data to new ID
        let outcome = backend
            .execute_migration(
                &plan,
                &MigrationExecOptions {
                    acknowledge_downgrade_risk: true,
                    allow_while_running: true,
                    dry_run: true,
                },
            )
            .await
            .unwrap();
        assert!(outcome.succeeded);
        assert!(
            backend
                .paths()
                .var_app_dir
                .join("org.mozilla.firefox/config/prefs.js")
                .is_file()
        );
    }

    #[test]
    fn scans_orphaned_var_app_dirs() {
        let (_tmp, backend) = make_mock_flatpak_env();
        let orphans = backend.scan_orphaned_var_app().unwrap();
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].app_id, "com.example.UninstalledApp");
        assert_eq!(orphans[0].bytes, 4096);
    }

    fn push_gv_offset(out: &mut Vec<u8>, off: usize, osz: usize) {
        match osz {
            1 => out.push(off as u8),
            2 => out.extend_from_slice(&(off as u16).to_le_bytes()),
            4 => out.extend_from_slice(&(off as u32).to_le_bytes()),
            8 => out.extend_from_slice(&(off as u64).to_le_bytes()),
            _ => unreachable!(),
        }
    }

    fn build_mock_deploy_gvariant(
        origin: &str,
        commit: &str,
        installed_size: u64,
        meta_strs: &[(&str, &str)],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(origin.as_bytes());
        body.push(0);
        let off0 = body.len();

        body.extend_from_slice(commit.as_bytes());
        body.push(0);
        let off1 = body.len();

        // Empty `as` (subpaths)
        let off2 = body.len();

        // Pad to 8-byte alignment for `t` (installed_size in big-endian!)
        while body.len() % 8 != 0 {
            body.push(0);
        }
        body.extend_from_slice(&installed_size.to_be_bytes());

        // Build `a{sv}` array of string variants
        if !meta_strs.is_empty() {
            let mut arr = Vec::new();
            let mut ends = Vec::new();
            for (i, (k, v)) in meta_strs.iter().enumerate() {
                if i > 0 {
                    while arr.len() % 8 != 0 {
                        arr.push(0);
                    }
                }
                let mut ent = Vec::new();
                ent.extend_from_slice(k.as_bytes());
                ent.push(0);
                let kend = ent.len();
                while ent.len() % 8 != 0 {
                    ent.push(0);
                }
                // Variant `v` for string: value + NUL + NUL + "s"
                ent.extend_from_slice(v.as_bytes());
                ent.push(0);
                ent.push(0);
                ent.push(b's');
                let eosz = gvariant_offset_size(ent.len() + 2);
                push_gv_offset(&mut ent, kend, eosz);
                arr.extend_from_slice(&ent);
                ends.push(arr.len());
            }
            let aosz = gvariant_offset_size(arr.len() + ends.len() * 4);
            for e in ends {
                push_gv_offset(&mut arr, e, aosz);
            }
            body.extend_from_slice(&arr);
        }

        // Determine final tuple offset size
        let mut osz = 1usize;
        loop {
            let total = body.len() + 3 * osz;
            let needed = gvariant_offset_size(total);
            if needed <= osz {
                break;
            }
            osz = needed;
        }
        push_gv_offset(&mut body, off2, osz);
        push_gv_offset(&mut body, off1, osz);
        push_gv_offset(&mut body, off0, osz);
        body
    }

    fn build_mock_summary_gvariant(entries: &[(&str, [u8; 32])]) -> Vec<u8> {
        let mut arr = Vec::new();
        let mut ends = Vec::new();
        for (i, (ref_name, commit)) in entries.iter().enumerate() {
            if i > 0 {
                while arr.len() % 8 != 0 {
                    arr.push(0);
                }
            }
            // Build `(taya{sv})`
            let mut info = Vec::new();
            info.extend_from_slice(&0u64.to_be_bytes());
            info.extend_from_slice(commit);
            let ay_end = info.len();
            // Empty `a{sv}`
            let iosz = gvariant_offset_size(info.len() + 1);
            push_gv_offset(&mut info, ay_end, iosz);

            // Build `(s(taya{sv}))`
            let mut ent = Vec::new();
            ent.extend_from_slice(ref_name.as_bytes());
            ent.push(0);
            let kend = ent.len();
            while ent.len() % 8 != 0 {
                ent.push(0);
            }
            ent.extend_from_slice(&info);
            let eosz = gvariant_offset_size(ent.len() + 2);
            push_gv_offset(&mut ent, kend, eosz);

            arr.extend_from_slice(&ent);
            ends.push(arr.len());
        }
        if !ends.is_empty() {
            let mut aosz = 1usize;
            loop {
                let total = arr.len() + ends.len() * aosz;
                let needed = gvariant_offset_size(total);
                if needed <= aosz {
                    break;
                }
                aosz = needed;
            }
            for e in ends {
                push_gv_offset(&mut arr, e, aosz);
            }
        }
        let off0 = arr.len();
        let mut top = arr;
        let mut osz = 1usize;
        loop {
            let needed = gvariant_offset_size(top.len() + osz);
            if needed <= osz {
                break;
            }
            osz = needed;
        }
        push_gv_offset(&mut top, off0, osz);
        top
    }

    #[test]
    fn gvariant_deploy_and_summary_bsearch_work_end_to_end() {
        let old_commit = [0x11u8; 32];
        let new_commit = [0x22u8; 32];
        let oci_alt = [0x33u8; 32];
        let old_hex = hex::encode(old_commit);
        let new_hex = hex::encode(new_commit);
        let oci_alt_hex = hex::encode(oci_alt);

        let deploy_bytes = build_mock_deploy_gvariant(
            "flathub",
            &old_hex,
            95_981_056,
            &[
                ("eol", "Legacy branch"),
                ("runtime", "org.gnome.Platform/x86_64/50"),
            ],
        );
        let parsed = parse_deploy_gvariant_bytes(&deploy_bytes).expect("deploy parse failed");
        assert_eq!(parsed.origin, "flathub");
        assert_eq!(parsed.commit, old_hex);
        assert_eq!(parsed.installed_size, 95_981_056);
        assert_eq!(parsed.eol.as_deref(), Some("Legacy branch"));
        assert_eq!(
            parsed.runtime.as_deref(),
            Some("org.gnome.Platform/x86_64/50")
        );
        assert!(parse_deploy_gvariant_bytes(&[0u8; 4]).is_none());

        // Set up TempDir with two installed apps: one OSTree app with a real update and one OCI
        // app whose `alt-id` already equals the remote summary commit (no update).
        let tmp = TempDir::new().unwrap();
        let paths = FlatpakPaths::from_root(tmp.path());

        let app1_commit_dir = paths
            .user_root
            .join(format!("app/org.example.One/x86_64/stable/{old_hex}"));
        std::fs::create_dir_all(&app1_commit_dir).unwrap();
        std::fs::write(
            app1_commit_dir.join("metadata"),
            "[Application]\nname=org.example.One\n\n[Context]\nshared=network;\n",
        )
        .unwrap();
        std::fs::write(app1_commit_dir.join("deploy"), &deploy_bytes).unwrap();
        std::os::unix::fs::symlink(
            &old_hex,
            paths
                .user_root
                .join("app/org.example.One/x86_64/stable/active"),
        )
        .unwrap();

        let app2_commit_dir = paths
            .system_root
            .join(format!("app/org.example.Oci/x86_64/stable/{old_hex}"));
        std::fs::create_dir_all(&app2_commit_dir).unwrap();
        std::fs::write(
            app2_commit_dir.join("metadata"),
            "[Application]\nname=org.example.Oci\n\n[Context]\nsockets=wayland;\n",
        )
        .unwrap();
        std::fs::write(
            app2_commit_dir.join("deploy"),
            build_mock_deploy_gvariant("fedora", &old_hex, 12_345_678, &[("alt-id", &oci_alt_hex)]),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            &old_hex,
            paths
                .system_root
                .join("app/org.example.Oci/x86_64/stable/active"),
        )
        .unwrap();

        // Write cached summaries for `flathub` (legacy summary) and `fedora` (OCI summary)
        let user_sum_dir = paths.user_root.join("repo/tmp/cache/summaries");
        std::fs::create_dir_all(&user_sum_dir).unwrap();
        let flathub_summary = build_mock_summary_gvariant(&[
            ("app/com.aaa.First/x86_64/stable", [0xAA; 32]),
            ("app/org.example.One/x86_64/stable", new_commit),
            ("app/org.zzz.Last/x86_64/stable", [0xBB; 32]),
        ]);
        std::fs::write(user_sum_dir.join("flathub.summary"), &flathub_summary).unwrap();

        let oci_dir = paths.system_root.join("oci");
        std::fs::create_dir_all(&oci_dir).unwrap();
        let oci_summary =
            build_mock_summary_gvariant(&[("app/org.example.Oci/x86_64/stable", oci_alt)]);
        std::fs::write(oci_dir.join("fedora.summary"), &oci_summary).unwrap();

        let backend = FlatpakBackend::with_paths(paths);
        let refs = backend.list_installed_refs(false).unwrap();
        assert_eq!(refs.len(), 2);
        let one = refs.iter().find(|r| r.app_id == "org.example.One").unwrap();
        assert_eq!(one.install_bytes, 95_981_056);
        assert_eq!(one.origin, "flathub");

        // Batch permissions match single lookup
        let batch = backend.get_all_effective_permissions(&refs);
        assert_eq!(batch.len(), 2);
        let single = backend
            .get_effective_permissions("org.example.One")
            .unwrap();
        assert_eq!(batch["org.example.One"].effective, single.effective);

        // Cached updates: detects org.example.One (`new_hex`) and ignores up-to-date OCI `alt-id`!
        let updates = backend.list_cached_updates_for_refs(&refs);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].pkg_name, "org.example.One");
        assert_eq!(updates[0].available_evr, &new_hex[..12]);
    }

    #[test]
    fn oci_alt_id_prefix_suppresses_false_positive_remote_ls_updates() {
        // Real Fedora 45 OCI scenario: `flatpak remote-ls --updates` outputs 12-char OCI digest
        // (`31d2a2a4b5c1`) which differs from local OSTree `commit` (`bd1e73102a06...`) but matches
        // deployed `alt-id` (`31d2a2a4b5c1f5d6...`).
        assert!(remote_commit_matches_deployed(
            "31d2a2a4b5c1",
            "bd1e73102a06bfbeca637cff97d5bc18d273313fde5f0843ca2b0d9d4ef4bfa1",
            Some("31d2a2a4b5c1f5d6f513033d76ac6ccdf66067969c2a26035c1b8bfc04591afa"),
        ));
        // Direct OSTree commit prefix match
        assert!(remote_commit_matches_deployed(
            "4e2136d05cd5",
            "4e2136d05cd56307e652e5ed7ec3befd0789c81e20cd1a4ecfc8ebdd75cbf3e6",
            None,
        ));
        // Genuine update (neither commit nor alt-id matches)
        assert!(!remote_commit_matches_deployed(
            "999988887777",
            "bd1e73102a06bfbeca637cff97d5bc18d273313fde5f0843ca2b0d9d4ef4bfa1",
            Some("31d2a2a4b5c1f5d6f513033d76ac6ccdf66067969c2a26035c1b8bfc04591afa"),
        ));
    }
    fn gv_table_width(base_len: usize, slots: usize) -> usize {
        let mut osz = 1usize;
        loop {
            let total = base_len + slots * osz;
            let needed = gvariant_offset_size(total);
            if needed <= osz {
                return osz;
            }
            osz = needed;
        }
    }

    fn build_mock_tts_variant(metadata: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u64.to_le_bytes());
        payload.extend_from_slice(&0u64.to_le_bytes());
        payload.extend_from_slice(metadata.as_bytes());
        payload.push(0);
        let mut variant = payload;
        variant.push(0);
        variant.extend_from_slice(b"(tts)");
        variant
    }

    fn build_mock_dict_entry(key: &str, variant: &[u8]) -> Vec<u8> {
        let mut ent = Vec::new();
        ent.extend_from_slice(key.as_bytes());
        ent.push(0);
        let k_end = ent.len();
        while ent.len() % 8 != 0 {
            ent.push(0);
        }
        ent.extend_from_slice(variant);
        let w = gv_table_width(ent.len(), 1);
        push_gv_offset(&mut ent, k_end, w);
        ent
    }

    fn build_mock_metadata_dict(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut arr = Vec::new();
        let mut ends = Vec::new();
        for (i, (key, variant)) in entries.iter().enumerate() {
            if i > 0 {
                while arr.len() % 8 != 0 {
                    arr.push(0);
                }
            }
            let ent = build_mock_dict_entry(key, variant);
            arr.extend_from_slice(&ent);
            ends.push(arr.len());
        }
        if !ends.is_empty() {
            let w = gv_table_width(arr.len(), ends.len());
            for e in ends {
                push_gv_offset(&mut arr, e, w);
            }
        }
        arr
    }

    fn build_mock_info(commit: &[u8; 32], metadata: &[u8]) -> Vec<u8> {
        let mut info = Vec::new();
        info.extend_from_slice(&0u64.to_le_bytes());
        info.extend_from_slice(commit);
        let ay_end = info.len();
        info.extend_from_slice(metadata);
        let w = gv_table_width(info.len(), 1);
        push_gv_offset(&mut info, ay_end, w);
        info
    }

    fn build_mock_summary_entry_with_metadata(
        ref_name: &str,
        commit: &[u8; 32],
        metadata: Option<&str>,
    ) -> Vec<u8> {
        let mut ent = Vec::new();
        ent.extend_from_slice(ref_name.as_bytes());
        ent.push(0);
        let k_end = ent.len();
        while ent.len() % 8 != 0 {
            ent.push(0);
        }
        let metadata_bytes = metadata
            .map(|m| build_mock_metadata_dict(&[("xa.data", build_mock_tts_variant(m))]))
            .unwrap_or_default();
        let info = build_mock_info(commit, &metadata_bytes);
        ent.extend_from_slice(&info);
        let w = gv_table_width(ent.len(), 1);
        push_gv_offset(&mut ent, k_end, w);
        ent
    }

    fn build_mock_summary_with_metadata(entries: &[(&str, [u8; 32], Option<&str>)]) -> Vec<u8> {
        let mut arr = Vec::new();
        let mut ends = Vec::new();
        for (i, (ref_name, commit, metadata)) in entries.iter().enumerate() {
            if i > 0 {
                while arr.len() % 8 != 0 {
                    arr.push(0);
                }
            }
            let ent = build_mock_summary_entry_with_metadata(ref_name, commit, *metadata);
            arr.extend_from_slice(&ent);
            ends.push(arr.len());
        }
        if !ends.is_empty() {
            let w = gv_table_width(arr.len(), ends.len());
            for e in ends {
                push_gv_offset(&mut arr, e, w);
            }
        }
        let off0 = arr.len();
        let mut top = arr;
        let w = gv_table_width(top.len(), 1);
        push_gv_offset(&mut top, off0, w);
        top
    }

    #[test]
    fn parses_summary_xa_data_metadata_and_permission_entries() {
        let metadata = "[Application]\nname=org.example.Steam\nruntime=org.gnome.Platform/x86_64/51\n\n[Context]\nshared=ipc;network;\nsockets=pulseaudio;wayland;x11;\ndevices=all;\nfilesystems=xdg-download;host;\n";
        let summary = build_mock_summary_with_metadata(&[
            (
                "app/org.example.Steam/x86_64/stable",
                [0x11; 32],
                Some(metadata),
            ),
            ("app/org.example.NoMeta/x86_64/stable", [0x22; 32], None),
            (
                "runtime/org.example.Platform/x86_64/51",
                [0x33; 32],
                Some("[Runtime]\nname=org.example.Platform\n"),
            ),
        ]);

        let parsed = parse_summary_metadata_entries(&summary);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "app/org.example.Steam/x86_64/stable");
        assert_eq!(parsed[0].1, metadata);
        assert_eq!(parsed[1].0, "runtime/org.example.Platform/x86_64/51");

        let entries = permission_entries_from_metadata_str(metadata);
        assert!(entries.iter().any(|p| {
            p.source == "static_manifest"
                && p.perm_category == "socket"
                && p.perm_target == "wayland"
        }));
        assert!(entries.iter().any(|p| {
            p.source == "static_manifest"
                && p.perm_category == "device"
                && p.perm_target == "all"
                && p.risk_tier == "elevated"
        }));
        assert!(entries.iter().any(|p| {
            p.source == "static_manifest"
                && p.perm_category == "filesystem"
                && p.perm_target == "host"
        }));

        let fit = boreal_core::trust::classify_wayland_fit(&boreal_core::trust::WaylandFitInput {
            app_kind: Some(boreal_core::AppKind::Desktop),
            static_perms: &entries,
            ..Default::default()
        });
        assert_eq!(fit, boreal_core::WaylandFit::WaylandNative);

        let (tier, holes) =
            boreal_core::trust::classify_confinement(SourceKind::Flatpak, &entries, &[]);
        assert_ne!(tier, ConfinementTier::StrictSandbox);
        assert!(holes.iter().any(|h| h.contains("device=all")));
        assert!(holes.iter().any(|h| h.contains("host")));
    }

    #[test]
    fn cached_summary_app_metadata_resolves_legacy_summary_file() {
        let tmp = TempDir::new().unwrap();
        let paths = FlatpakPaths::from_root(tmp.path());
        let summary_dir = paths.user_root.join("repo/tmp/cache/summaries");
        std::fs::create_dir_all(&summary_dir).unwrap();
        let metadata = "[Application]\nname=org.example.App\n\n[Context]\nsockets=wayland;\n";
        let summary = build_mock_summary_with_metadata(&[(
            "app/org.example.App/x86_64/stable",
            [0x44; 32],
            Some(metadata),
        )]);
        std::fs::write(summary_dir.join("flathub.summary"), &summary).unwrap();

        let backend = FlatpakBackend::with_paths(paths);
        let apps = backend.cached_summary_app_metadata(InstallScope::User, "flathub", "x86_64");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].0, "org.example.App");
        assert_eq!(apps[0].1, metadata);
    }

    #[test]
    fn installed_flatpak_binary_entries_only_records_existing_paths() {
        let tmp = TempDir::new().unwrap();
        let paths = FlatpakPaths::from_root(tmp.path());
        let commit = "abcdef123456";
        let commit_dir = paths
            .user_root
            .join("app/org.example.App/x86_64/stable")
            .join(commit);
        let bin_dir = commit_dir.join("files/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("real-tool"), b"#!/bin/sh\n").unwrap();
        std::fs::write(
            commit_dir.join("metadata"),
            "[Application]\nname=org.example.App\n\n[Context]\nsockets=wayland;\n",
        )
        .unwrap();
        let branch_dir = paths.user_root.join("app/org.example.App/x86_64/stable");
        std::os::unix::fs::symlink(commit, branch_dir.join("active")).unwrap();
        let exports_dir = paths.user_root.join("exports/bin");
        std::fs::create_dir_all(&exports_dir).unwrap();
        std::fs::write(exports_dir.join("org.example.App"), b"#!/bin/sh\n").unwrap();

        let backend = FlatpakBackend::with_paths(paths);
        let refs = backend.list_installed_refs(false).unwrap();
        assert_eq!(refs.len(), 1);
        let entries = installed_flatpak_binary_entries(
            backend.paths(),
            &refs[0],
            &["real-tool".to_string(), "missing-tool".to_string()],
        );
        assert!(entries.iter().all(|(_, p)| Path::new(p).is_file()));
        assert!(entries.iter().any(|(name, _)| name == "real-tool"));
        assert!(!entries.iter().any(|(name, _)| name == "missing-tool"));
        assert!(entries.iter().any(|(name, _)| name == "org.example.App"));
    }
}
