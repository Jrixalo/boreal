// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Live inspection and safe cleanup of Boreal-managed local data for the
//! Legal & Privacy → Data Management centre.
//!
//! All destructive helpers are confined to Boreal-managed directories, never
//! follow symbolic links, preserve application data, snapshots, active
//! downloads and recovery journals, and let callers confirm with the user first.

use crate::{BorealPaths, StateDb};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Live local storage breakdown for Boreal-managed paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDataUsage {
    pub total_bytes: u64,
    pub cache_bytes: u64,
    pub state_bytes: u64,
    pub data_bytes: u64,
    pub config_bytes: u64,
    pub catalog_db_bytes: u64,
    pub media_cache_bytes: u64,
    pub icon_cache_bytes: u64,
    pub screenshot_cache_bytes: u64,
    pub downloads_bytes: u64,
    pub snapshots_bytes: u64,
    pub state_db_bytes: u64,
    /// Boreal writes diagnostics to the terminal/stderr, not persistent log files.
    pub diagnostic_logs_bytes: u64,
}

/// Directory/path locations shown in Data Management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataLocation {
    pub label: String,
    pub path: PathBuf,
}

/// Size of one file/directory tree without following symbolic links.
pub fn size_no_follow(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        return 0;
    }
    if ft.is_file() {
        return meta.len();
    }
    if !ft.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        total = total.saturating_add(size_no_follow(&entry.path()));
    }
    total
}

fn catalog_db_size(cache_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_catalog = name.starts_with("catalog.")
            && (name.ends_with(".db") || name.ends_with(".db-wal") || name.ends_with(".db-shm"));
        if is_catalog {
            total = total.saturating_add(size_no_follow(&entry.path()));
        }
    }
    total
}

/// Inspect live Boreal-managed local storage.
pub fn inspect_local_data(paths: &BorealPaths) -> LocalDataUsage {
    let cache_bytes = size_no_follow(&paths.cache_dir);
    let state_bytes = size_no_follow(&paths.state_dir);
    let data_bytes = size_no_follow(&paths.data_dir);
    let config_bytes = size_no_follow(&paths.config_dir);
    let total_bytes = cache_bytes
        .saturating_add(state_bytes)
        .saturating_add(data_bytes)
        .saturating_add(config_bytes);
    let by_kind = if paths.state_db().is_file() {
        StateDb::open(paths)
            .ok()
            .and_then(|db| db.media_bytes_by_kind().ok())
            .unwrap_or_default()
    } else {
        std::collections::BTreeMap::new()
    };
    let icon_cache_bytes = by_kind.get("icon").copied().unwrap_or(0);
    let screenshot_cache_bytes = by_kind
        .get("screenshot")
        .copied()
        .unwrap_or(0)
        .saturating_add(by_kind.get("banner").copied().unwrap_or(0));
    LocalDataUsage {
        total_bytes,
        cache_bytes,
        state_bytes,
        data_bytes,
        config_bytes,
        catalog_db_bytes: catalog_db_size(&paths.cache_dir),
        media_cache_bytes: size_no_follow(&paths.media_cache_dir()),
        icon_cache_bytes,
        screenshot_cache_bytes,
        downloads_bytes: size_no_follow(&paths.cache_dir.join("downloads")),
        snapshots_bytes: size_no_follow(&paths.snapshots_dir()),
        state_db_bytes: size_no_follow(&paths.state_db()),
        diagnostic_logs_bytes: 0,
    }
}

/// Human-readable location list for the Data Management page.
pub fn data_locations(paths: &BorealPaths) -> Vec<DataLocation> {
    vec![
        DataLocation {
            label: "Cache directory".to_string(),
            path: paths.cache_dir.clone(),
        },
        DataLocation {
            label: "Catalogue database".to_string(),
            path: paths.cache_dir.clone(),
        },
        DataLocation {
            label: "Media cache".to_string(),
            path: paths.media_cache_dir(),
        },
        DataLocation {
            label: "Download cache".to_string(),
            path: paths.cache_dir.join("downloads"),
        },
        DataLocation {
            label: "State directory".to_string(),
            path: paths.state_dir.clone(),
        },
        DataLocation {
            label: "Transaction journal (state.db)".to_string(),
            path: paths.state_db(),
        },
        DataLocation {
            label: "Data directory".to_string(),
            path: paths.data_dir.clone(),
        },
        DataLocation {
            label: "Snapshots".to_string(),
            path: paths.snapshots_dir(),
        },
        DataLocation {
            label: "Config directory".to_string(),
            path: paths.config_dir.clone(),
        },
        DataLocation {
            label: "UI preferences".to_string(),
            path: paths.config_dir.join("ui-settings.json"),
        },
    ]
}

fn remove_entry_no_follow(path: &Path) -> Result<u64, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(format!("cannot inspect {}: {err}", path.display())),
    };
    let ft = meta.file_type();
    if ft.is_symlink() || ft.is_file() {
        let len = if ft.is_file() { meta.len() } else { 0 };
        fs::remove_file(path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        return Ok(len);
    }
    if ft.is_dir() {
        let mut freed = 0u64;
        let entries =
            fs::read_dir(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        for entry in entries.flatten() {
            freed = freed.saturating_add(remove_entry_no_follow(&entry.path())?);
        }
        fs::remove_dir(path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        return Ok(freed);
    }
    Ok(0)
}

fn clear_directory_contents(dir: &Path) -> Result<u64, String> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(format!("cannot inspect {}: {err}", dir.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("refusing to clean symbolic link {}", dir.display()));
    }
    if !meta.file_type().is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let mut freed = 0u64;
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        freed = freed.saturating_add(remove_entry_no_follow(&entry.path())?);
    }
    Ok(freed)
}

/// Clear Boreal's rebuildable icon/screenshot media cache (files and SQLite index).
pub fn clear_media_cache(paths: &BorealPaths) -> Result<u64, String> {
    let media_dir = paths.media_cache_dir();
    if !media_dir.starts_with(&paths.cache_dir) {
        return Err("media cache is outside the Boreal cache directory".to_string());
    }
    match fs::symlink_metadata(&media_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "refusing to clean symbolic link {}",
                media_dir.display()
            ));
        }
        Ok(meta) if !meta.file_type().is_dir() => {
            return Err(format!("{} is not a directory", media_dir.display()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(format!("cannot inspect {}: {err}", media_dir.display())),
    }
    // Check the state database before deleting any files so a locked database aborts
    // the cleanup without leaving a stale cache index.
    if paths.state_db().is_file() {
        let db = StateDb::open(paths).map_err(|e| format!("cannot open state database: {e}"))?;
        db.clear_media_cache_index()
            .map_err(|e| format!("cannot clear media cache index: {e}"))?;
    }
    let freed = clear_directory_contents(&media_dir)?;
    // Recreate the empty cache directory for future media writes.
    let _ = fs::create_dir_all(&media_dir);
    Ok(freed)
}

/// Clear completed vendor/package downloads under `~/.cache/boreal/downloads`.
pub fn clear_download_cache(paths: &BorealPaths) -> Result<u64, String> {
    let dir = paths.cache_dir.join("downloads");
    if !dir.starts_with(&paths.cache_dir) {
        return Err("download cache is outside the Boreal cache directory".to_string());
    }
    clear_directory_contents(&dir)
}

/// Delete finished transaction journal entries while preserving active/recovery entries.
pub fn clear_terminal_history(paths: &BorealPaths) -> Result<usize, String> {
    if !paths.state_db().is_file() {
        return Ok(0);
    }
    let db = StateDb::open(paths).map_err(|e| format!("cannot open state database: {e}"))?;
    db.purge_terminal_transactions()
        .map_err(|e| format!("cannot clear transaction history: {e}"))
}

/// Remove the GUI preferences file so defaults are restored on next launch.
pub fn reset_ui_preferences(paths: &BorealPaths) -> Result<bool, String> {
    let path = paths.config_dir.join("ui-settings.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_dir() {
                return Err(format!(
                    "{} is a directory, not a preferences file",
                    path.display()
                ));
            }
            fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot inspect {}: {err}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InstallScope, TxRecord, TxState, UpdateLane};
    use tempfile::TempDir;

    fn sample_tx(id: &str, state: TxState) -> TxRecord {
        TxRecord {
            tx_id: id.to_string(),
            created_at: 1,
            updated_at: 1,
            priority: 0,
            state,
            phase_cancellable: false,
            backend: "flatpak".to_string(),
            operation: "install".to_string(),
            scope: InstallScope::User,
            lane: UpdateLane::Lane1Live,
            targets_json: "[]".to_string(),
            resolved_plan_json: None,
            pre_snapshot_ref: None,
            progress_pct: 0.0,
            bytes_done: 0,
            bytes_total: 0,
            retry_count: 0,
            error_code: None,
            error_detail: None,
            boot_id: "boot".to_string(),
        }
    }

    #[test]
    fn inspect_and_safe_cleanup_do_not_follow_symlinks_or_delete_snapshots() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let outside = tmp.path().join("outside-secret");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"do not touch").unwrap();

        fs::create_dir_all(paths.cache_dir.join("downloads")).unwrap();
        fs::write(paths.cache_dir.join("catalog.g1.db"), vec![1u8; 1024]).unwrap();
        fs::write(paths.cache_dir.join("downloads/vendor.rpm"), vec![2u8; 512]).unwrap();
        fs::create_dir_all(paths.media_cache_dir()).unwrap();
        fs::write(paths.media_cache_dir().join("icon.webp"), vec![3u8; 256]).unwrap();
        std::os::unix::fs::symlink(&outside, paths.media_cache_dir().join("evil-link")).unwrap();
        fs::write(paths.media_cache_dir().join("evil-file"), b"x").unwrap();
        std::os::unix::fs::symlink(
            outside.join("keep.txt"),
            paths.media_cache_dir().join("file-link"),
        )
        .unwrap();

        fs::create_dir_all(paths.snapshots_dir()).unwrap();
        fs::write(paths.snapshots_dir().join("keep.snap"), vec![4u8; 2048]).unwrap();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.config_dir.join("ui-settings.json"), b"{}").unwrap();

        let usage = inspect_local_data(&paths);
        assert_eq!(usage.catalog_db_bytes, 1024);
        assert_eq!(usage.downloads_bytes, 512);
        assert_eq!(usage.media_cache_bytes, 256 + 1); // symlink targets are not followed/counted
        assert_eq!(usage.snapshots_bytes, 2048);
        assert_eq!(usage.diagnostic_logs_bytes, 0);
        assert!(usage.total_bytes >= 1024 + 512 + 257 + 2048 + 2);

        // Clearing media removes symlinks, not their targets.
        let freed = clear_media_cache(&paths).unwrap();
        assert!(freed >= 257);
        assert!(outside.join("keep.txt").is_file());
        assert!(paths.media_cache_dir().is_dir());
        assert!(!paths.media_cache_dir().join("icon.webp").exists());

        // Clearing downloads affects only downloads; snapshots and config stay.
        let freed = clear_download_cache(&paths).unwrap();
        assert_eq!(freed, 512);
        assert!(paths.snapshots_dir().join("keep.snap").is_file());
        assert!(paths.config_dir.join("ui-settings.json").is_file());
        assert_eq!(
            inspect_local_data(&paths).catalog_db_bytes,
            1024,
            "catalogue DB is never removed by cache cleanup"
        );

        assert!(reset_ui_preferences(&paths).unwrap());
        assert!(!paths.config_dir.join("ui-settings.json").exists());
        assert!(!reset_ui_preferences(&paths).unwrap());
    }

    #[test]
    fn clear_terminal_history_preserves_active_and_recovery_entries() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let db = StateDb::open(&paths).unwrap();
        db.enqueue_tx(&sample_tx("gui-1-1", TxState::Committed))
            .unwrap();
        db.enqueue_tx(&sample_tx("gui-2-2", TxState::Failed))
            .unwrap();
        db.enqueue_tx(&sample_tx("gui-3-3", TxState::Canceled))
            .unwrap();
        db.enqueue_tx(&sample_tx("gui-4-4", TxState::Downloading))
            .unwrap();
        db.enqueue_tx(&sample_tx("gui-5-5", TxState::StagedReboot))
            .unwrap();
        db.enqueue_tx(&sample_tx("gui-6-6", TxState::InterruptedRecoverable))
            .unwrap();
        drop(db);

        let removed = clear_terminal_history(&paths).unwrap();
        assert_eq!(removed, 3);
        let db = StateDb::open(&paths).unwrap();
        let remaining: Vec<String> = db
            .list_transactions(20)
            .unwrap()
            .into_iter()
            .map(|tx| tx.tx_id)
            .collect();
        assert!(remaining.contains(&"gui-4-4".to_string()));
        assert!(remaining.contains(&"gui-5-5".to_string()));
        assert!(remaining.contains(&"gui-6-6".to_string()));
        assert!(!remaining.contains(&"gui-1-1".to_string()));
    }
}
