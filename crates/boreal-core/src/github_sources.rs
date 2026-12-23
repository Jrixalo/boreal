// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! User-configured GitHub repository sources for Boreal's store.
//!
//! A repository can be added as `owner/repo`, `github.com/owner/repo`, or a
//! GitHub URL (`https://github.com/owner/repo`, optionally with `.git`, a
//! trailing slash or a repository sub-page). Sources are stored locally in
//! `~/.config/boreal/github-repos.json`; adding or listing them performs no
//! network requests.

use crate::BorealPaths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Schema version written to `github-repos.json`.
pub const GITHUB_REPO_STORE_VERSION: u32 = 1;
/// Canonical GitHub host used in stored repository URLs.
pub const GITHUB_HOST: &str = "github.com";

const EMBEDDED_CURATED_SOURCES: &str = include_str!("../../../data/github-sources.json");

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GitHubRepoError {
    #[error("enter a GitHub repository as owner/repo or https://github.com/owner/repo")]
    InvalidFormat,
    #[error("invalid GitHub owner name '{0}'")]
    InvalidOwner(String),
    #[error("invalid GitHub repository name '{0}'")]
    InvalidRepo(String),
    #[error("GitHub repository '{0}' is already added")]
    AlreadyAdded(String),
    #[error("GitHub repository '{0}' is not configured")]
    NotFound(String),
    #[error("could not access GitHub repository store: {0}")]
    Io(String),
    #[error("invalid GitHub repository store JSON: {0}")]
    Json(String),
}

/// One configured GitHub repository source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepoSource {
    /// Stable identifier: `github:<lowercase owner/repo>`.
    pub id: String,
    pub owner: String,
    pub repo: String,
    /// Display name preserving the casing supplied by the user.
    pub full_name: String,
    /// Canonical HTTPS repository URL.
    pub url: String,
    pub clone_url: String,
    pub releases_url: String,
    pub enabled: bool,
    /// UNIX epoch seconds when the source was added (0 for bundled curated sources).
    #[serde(default)]
    pub added_at: i64,
    /// Curated category for bundled sources; empty for user-added repositories.
    #[serde(default)]
    pub category: String,
}

impl GitHubRepoSource {
    pub fn new(
        owner: &str,
        repo: &str,
        enabled: bool,
        added_at: i64,
    ) -> Result<Self, GitHubRepoError> {
        let (owner, repo) = normalize_github_repo(owner, repo)?;
        let full_name = format!("{owner}/{repo}");
        let url = format!("https://{GITHUB_HOST}/{full_name}");
        Ok(Self {
            id: format!("github:{}", full_name.to_ascii_lowercase()),
            owner,
            repo,
            full_name,
            clone_url: format!("{url}.git"),
            releases_url: format!("{url}/releases"),
            url,
            enabled,
            added_at,
            category: String::new(),
        })
    }

    /// Lowercase deduplication key (`owner/repo`).
    pub fn key(&self) -> String {
        self.full_name.to_ascii_lowercase()
    }
}

/// Parse `owner/repo`, `github.com/owner/repo`, or a GitHub URL into a source.
pub fn parse_github_repo_input(
    input: &str,
    enabled: bool,
    added_at: i64,
) -> Result<GitHubRepoSource, GitHubRepoError> {
    let raw = input.trim();
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(GitHubRepoError::InvalidFormat);
    }

    // Git SSH shorthand: git@github.com:owner/repo(.git)
    if let Some(rest) = raw.strip_prefix("git@github.com:") {
        let (owner, repo) = split_owner_repo_path(rest, true)?;
        return GitHubRepoSource::new(owner, repo, enabled, added_at);
    }

    // Scheme URL: https://github.com/owner/repo[/...]
    if let Some((scheme, after_scheme)) = raw.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return Err(GitHubRepoError::InvalidFormat);
        }
        let (host, path) = after_scheme.split_once('/').unwrap_or((after_scheme, ""));
        let host_lower = host.to_ascii_lowercase();
        if host_lower != GITHUB_HOST && host_lower != "www.github.com" {
            return Err(GitHubRepoError::InvalidFormat);
        }
        let (owner, repo) = split_owner_repo_path(path, true)?;
        return GitHubRepoSource::new(owner, repo, enabled, added_at);
    }

    // Bare github.com/owner/repo without scheme.
    let lower = raw.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("github.com/")
        .map(|_| &raw["github.com/".len()..])
        .or_else(|| {
            lower
                .strip_prefix("www.github.com/")
                .map(|_| &raw["www.github.com/".len()..])
        })
    {
        let (owner, repo) = split_owner_repo_path(rest, true)?;
        return GitHubRepoSource::new(owner, repo, enabled, added_at);
    }

    // Bare owner/repo.
    let (owner, repo) = split_owner_repo_path(raw, false)?;
    GitHubRepoSource::new(owner, repo, enabled, added_at)
}

fn split_owner_repo_path(path: &str, allow_subpath: bool) -> Result<(&str, &str), GitHubRepoError> {
    let path = path
        .split(['?', '#'])
        .next()
        .unwrap_or(path)
        .trim_matches('/');
    if path.is_empty() {
        return Err(GitHubRepoError::InvalidFormat);
    }
    let mut segments = path.split('/');
    let owner = segments.next().unwrap_or("");
    let repo = segments.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        return Err(GitHubRepoError::InvalidFormat);
    }
    if !allow_subpath && segments.any(|part| !part.is_empty()) {
        return Err(GitHubRepoError::InvalidFormat);
    }
    Ok((owner, strip_git_suffix(repo)))
}

fn strip_git_suffix(repo: &str) -> &str {
    let lowered = repo.to_ascii_lowercase();
    if lowered.ends_with(".git") && repo.len() > 4 {
        &repo[..repo.len() - 4]
    } else {
        repo
    }
}

fn normalize_github_repo(owner: &str, repo: &str) -> Result<(String, String), GitHubRepoError> {
    let owner = owner.trim();
    let repo = strip_git_suffix(repo.trim());
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(GitHubRepoError::InvalidOwner(owner.to_string()));
    }
    if repo.is_empty()
        || repo.len() > 100
        || repo == "."
        || repo == ".."
        || !repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(GitHubRepoError::InvalidRepo(repo.to_string()));
    }
    Ok((owner.to_string(), repo.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GitHubRepoStoreFile {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default)]
    repos: Vec<GitHubRepoSource>,
}

fn default_schema_version() -> u32 {
    GITHUB_REPO_STORE_VERSION
}

#[derive(Debug, Clone, Deserialize)]
struct CuratedGitHubSourcesFile {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default)]
    sources: Vec<CuratedGitHubSourceEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct CuratedGitHubSourceEntry {
    owner: String,
    repo: String,
    #[serde(default)]
    category: String,
}

static CURATED_SOURCES: OnceLock<Vec<GitHubRepoSource>> = OnceLock::new();

/// Bundled curated GitHub repository sources shown by default for fresh profiles.
///
/// The list is generated from verified, active GitHub repositories and stored in
/// `data/github-sources.json`. Entries are enabled by default and may be disabled
/// or removed like user-added sources; any user modification persists to
/// `~/.config/boreal/github-repos.json`.
pub fn curated_github_sources() -> &'static [GitHubRepoSource] {
    CURATED_SOURCES.get_or_init(|| {
        let file: CuratedGitHubSourcesFile = serde_json::from_str(EMBEDDED_CURATED_SOURCES)
            .expect("embedded data/github-sources.json must be valid JSON");
        debug_assert!(file.schema_version <= GITHUB_REPO_STORE_VERSION);
        let mut out: Vec<GitHubRepoSource> = Vec::new();
        for entry in file.sources {
            let Ok(mut source) = GitHubRepoSource::new(&entry.owner, &entry.repo, true, 0) else {
                continue;
            };
            source.category = entry.category;
            if !out.iter().any(|existing| existing.key() == source.key()) {
                out.push(source);
            }
        }
        out.sort_by_key(|source| source.key());
        out
    })
}

/// Persisted set of configured GitHub repository sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHubRepoStore {
    repos: Vec<GitHubRepoSource>,
}

impl GitHubRepoStore {
    /// Location of the user's GitHub source list (`<config>/github-repos.json`).
    pub fn store_path(paths: &BorealPaths) -> PathBuf {
        paths.config_dir.join("github-repos.json")
    }

    /// Store populated with the bundled curated GitHub sources (enabled by default).
    pub fn curated_default() -> Self {
        Self {
            repos: curated_github_sources().to_vec(),
        }
    }

    /// Load the configured sources. A fresh profile without a store file receives
    /// the bundled curated GitHub sources; once the user adds, removes or toggles
    /// anything, the resulting list is persisted to `github-repos.json`.
    /// Corrupt or invalid entries are ignored rather than preventing Boreal from starting.
    pub fn load_for_paths(paths: &BorealPaths) -> Self {
        let path = Self::store_path(paths);
        match fs::read_to_string(&path) {
            Ok(raw) => Self::from_json(&raw).unwrap_or_else(|_| Self::curated_default()),
            Err(_) => Self::curated_default(),
        }
    }

    /// Parse a store document; invalid entries are skipped and duplicates dropped.
    pub fn from_json(raw: &str) -> Result<Self, GitHubRepoError> {
        let file: GitHubRepoStoreFile =
            serde_json::from_str(raw).map_err(|e| GitHubRepoError::Json(e.to_string()))?;
        if file.schema_version > GITHUB_REPO_STORE_VERSION {
            return Err(GitHubRepoError::Json(format!(
                "unsupported schema version {}",
                file.schema_version
            )));
        }
        let mut repos: Vec<GitHubRepoSource> = Vec::new();
        for entry in file.repos {
            let Ok(mut source) =
                GitHubRepoSource::new(&entry.owner, &entry.repo, entry.enabled, entry.added_at)
            else {
                continue;
            };
            source.category = entry.category;
            if !repos.iter().any(|existing| existing.key() == source.key()) {
                repos.push(source);
            }
        }
        repos.sort_by_key(|a| a.key());
        Ok(Self { repos })
    }

    /// Serialize deterministically (sorted by canonical key).
    pub fn to_json(&self) -> Result<String, GitHubRepoError> {
        let mut repos = self.repos.clone();
        repos.sort_by_key(|a| a.key());
        let file = GitHubRepoStoreFile {
            schema_version: GITHUB_REPO_STORE_VERSION,
            repos,
        };
        serde_json::to_string_pretty(&file)
            .map(|mut s| {
                s.push('\n');
                s
            })
            .map_err(|e| GitHubRepoError::Json(e.to_string()))
    }

    /// Atomically persist the configured sources.
    pub fn save_for_paths(&self, paths: &BorealPaths) -> Result<(), GitHubRepoError> {
        fs::create_dir_all(&paths.config_dir).map_err(io_err)?;
        let target = Self::store_path(paths);
        let tmp = paths.config_dir.join(".github-repos.json.tmp");
        let payload = self.to_json()?;
        fs::write(&tmp, payload).map_err(io_err)?;
        fs::rename(&tmp, &target).map_err(io_err)?;
        Ok(())
    }

    /// Configured sources sorted by `owner/repo` (case-insensitive).
    pub fn list(&self) -> Vec<&GitHubRepoSource> {
        let mut out: Vec<&GitHubRepoSource> = self.repos.iter().collect();
        out.sort_by_key(|a| a.key());
        out
    }

    pub fn is_empty(&self) -> bool {
        self.repos.is_empty()
    }

    pub fn len(&self) -> usize {
        self.repos.len()
    }

    /// Find a configured source by `owner/repo`, URL, id, or canonical key.
    pub fn find(&self, input: &str) -> Option<&GitHubRepoSource> {
        let key = parse_github_repo_input(input, true, 0)
            .map(|s| s.key())
            .ok()
            .or_else(|| {
                let raw = input.trim().to_ascii_lowercase();
                raw.strip_prefix("github:").map(str::to_string)
            })?;
        self.repos.iter().find(|r| r.key() == key)
    }

    /// Add a repository from `owner/repo`, `github.com/owner/repo`, or a GitHub URL.
    pub fn add_input(
        &mut self,
        input: &str,
        added_at: i64,
    ) -> Result<GitHubRepoSource, GitHubRepoError> {
        let source = parse_github_repo_input(input, true, added_at)?;
        if self.repos.iter().any(|r| r.key() == source.key()) {
            return Err(GitHubRepoError::AlreadyAdded(source.full_name));
        }
        self.repos.push(source.clone());
        self.repos.sort_by_key(|a| a.key());
        Ok(source)
    }

    /// Remove a configured repository by `owner/repo` or GitHub URL.
    pub fn remove_input(&mut self, input: &str) -> Result<GitHubRepoSource, GitHubRepoError> {
        let key = parse_github_repo_input(input, true, 0)?.key();
        let Some(pos) = self.repos.iter().position(|r| r.key() == key) else {
            return Err(GitHubRepoError::NotFound(input.trim().to_string()));
        };
        Ok(self.repos.remove(pos))
    }

    /// Enable or disable a configured repository.
    pub fn set_enabled_input(
        &mut self,
        input: &str,
        enabled: bool,
    ) -> Result<GitHubRepoSource, GitHubRepoError> {
        let key = parse_github_repo_input(input, true, 0)?.key();
        let Some(source) = self.repos.iter_mut().find(|r| r.key() == key) else {
            return Err(GitHubRepoError::NotFound(input.trim().to_string()));
        };
        source.enabled = enabled;
        Ok(source.clone())
    }

    /// Add or replace entries programmatically (useful for tests and future sync).
    pub fn upsert(&mut self, source: GitHubRepoSource) {
        if let Some(existing) = self.repos.iter_mut().find(|r| r.key() == source.key()) {
            *existing = source;
        } else {
            self.repos.push(source);
        }
        self.repos.sort_by_key(|a| a.key());
    }
}

fn io_err(err: std::io::Error) -> GitHubRepoError {
    GitHubRepoError::Io(match err.kind() {
        ErrorKind::PermissionDenied => format!("permission denied: {err}"),
        _ => err.to_string(),
    })
}

/// Current UNIX epoch seconds (0 if the system clock predates 1970).
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_owner_repo_and_github_url_forms() {
        for input in [
            "Jrixalo/boreal",
            "https://github.com/Jrixalo/boreal",
            "http://github.com/Jrixalo/boreal",
            "https://www.github.com/Jrixalo/boreal/",
            "https://github.com/Jrixalo/boreal.git",
            "github.com/Jrixalo/boreal",
            "git@github.com:Jrixalo/boreal.git",
            "https://github.com/Jrixalo/boreal/releases",
            "  https://github.com/Jrixalo/boreal?tab=readme  ",
        ] {
            let parsed = parse_github_repo_input(input, true, 123).expect(input);
            assert_eq!(parsed.owner, "Jrixalo", "{input}");
            assert_eq!(parsed.repo, "boreal", "{input}");
            assert_eq!(parsed.full_name, "Jrixalo/boreal", "{input}");
            assert_eq!(parsed.url, "https://github.com/Jrixalo/boreal", "{input}");
            assert_eq!(parsed.clone_url, "https://github.com/Jrixalo/boreal.git");
            assert_eq!(
                parsed.releases_url,
                "https://github.com/Jrixalo/boreal/releases"
            );
            assert_eq!(parsed.id, "github:jrixalo/boreal");
            assert!(parsed.enabled);
            assert_eq!(parsed.added_at, 123);
        }
    }

    #[test]
    fn rejects_invalid_or_non_github_sources() {
        for input in [
            "",
            "   ",
            "boreal",
            "owner/repo/extra",
            "owner//repo",
            "https://gitlab.com/owner/repo",
            "https://github.com/owner",
            "https://github.com/owner/repo with spaces",
            "ftp://github.com/owner/repo",
            "-badowner/repo",
            "badowner-/repo",
            "owner/..",
            "owner/repo!",
        ] {
            assert!(
                parse_github_repo_input(input, true, 0).is_err(),
                "expected rejection for {input:?}"
            );
        }
    }

    #[test]
    fn curated_sources_are_bundled_valid_and_used_for_fresh_profiles() {
        let curated = curated_github_sources();
        assert!(
            curated.len() >= 100,
            "expected a large curated GitHub source list, got {}",
            curated.len()
        );
        let mut keys = std::collections::HashSet::new();
        for source in curated {
            assert!(source.enabled);
            assert_eq!(source.added_at, 0);
            assert!(
                !source.category.is_empty(),
                "{} missing category",
                source.full_name
            );
            assert!(source.url.starts_with("https://github.com/"));
            assert!(
                keys.insert(source.key()),
                "duplicate curated {}",
                source.full_name
            );
        }
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let fresh = GitHubRepoStore::load_for_paths(&paths);
        assert_eq!(fresh.len(), curated.len());
        assert!(!GitHubRepoStore::store_path(&paths).exists());
    }

    #[test]
    fn store_add_dedupe_toggle_remove_and_persist() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        let mut store = GitHubRepoStore::from_json(r#"{"schema_version":1,"repos":[]}"#).unwrap();
        assert!(store.is_empty());

        let added = store
            .add_input("https://github.com/Jrixalo/boreal", 100)
            .unwrap();
        assert_eq!(added.full_name, "Jrixalo/boreal");
        assert_eq!(store.len(), 1);
        // Duplicate by different form / case is rejected.
        let duplicate = store.add_input("jrixalo/BOREAL", 101).unwrap_err();
        assert!(matches!(duplicate, GitHubRepoError::AlreadyAdded(_)));

        let second = store.add_input("owner/tool", 102).unwrap();
        assert_eq!(second.full_name, "owner/tool");
        store.save_for_paths(&paths).unwrap();

        let store_path = GitHubRepoStore::store_path(&paths);
        assert!(store_path.is_file());
        let reloaded = GitHubRepoStore::load_for_paths(&paths);
        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded.list()[0].full_name, "Jrixalo/boreal");
        assert_eq!(reloaded.list()[1].full_name, "owner/tool");
        assert_eq!(
            reloaded
                .find("https://github.com/jrixalo/boreal.git")
                .unwrap()
                .full_name,
            "Jrixalo/boreal"
        );
        assert!(reloaded.find("github:owner/tool").is_some());

        let mut store = reloaded;
        let disabled = store.set_enabled_input("Jrixalo/boreal", false).unwrap();
        assert!(!disabled.enabled);
        store.save_for_paths(&paths).unwrap();
        let reloaded = GitHubRepoStore::load_for_paths(&paths);
        assert!(!reloaded.find("Jrixalo/boreal").unwrap().enabled);
        assert!(reloaded.find("owner/tool").unwrap().enabled);

        let removed = store.remove_input("https://github.com/owner/tool").unwrap();
        assert_eq!(removed.full_name, "owner/tool");
        let missing = store.remove_input("owner/tool").unwrap_err();
        assert!(matches!(missing, GitHubRepoError::NotFound(_)));
    }

    #[test]
    fn corrupt_store_file_is_ignored_gracefully() {
        let tmp = TempDir::new().unwrap();
        let paths = BorealPaths::from_root(tmp.path());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(GitHubRepoStore::store_path(&paths), b"not json").unwrap();
        let store = GitHubRepoStore::load_for_paths(&paths);
        assert_eq!(store.len(), curated_github_sources().len());
    }
}
