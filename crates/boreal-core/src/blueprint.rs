// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Declarative Workstation Blueprints (`boreal-blueprint.yaml`):
//! deterministic YAML round-trip via `serde-saphyr`, security validation, and live drift auditing.

use crate::model::{
    Blueprint, BlueprintApp, BlueprintAppImage, BlueprintCliTool, BlueprintPermissions, TrustTier,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

/// Maximum blueprint YAML document size accepted for parsing (4 MiB).
pub const MAX_BLUEPRINT_YAML_BYTES: usize = 4 * 1024 * 1024;
/// Current supported blueprint schema version.
pub const SUPPORTED_BLUEPRINT_SCHEMA_VERSION: u32 = 1;

/// Origin of a Blueprint document; remote URIs face strict security enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintOrigin {
    LocalFile,
    RemoteUri,
}

#[derive(Debug, Error)]
pub enum BlueprintError {
    #[error("blueprint YAML exceeds maximum allowed size ({MAX_BLUEPRINT_YAML_BYTES} bytes)")]
    TooLarge,
    #[error("failed to parse blueprint YAML: {0}")]
    Parse(String),
    #[error("failed to serialize blueprint YAML: {0}")]
    Serialize(String),
    #[error("blueprint validation failed: {0}")]
    Validation(String),
    #[error("blueprint security policy violation: {0}")]
    SecurityViolation(String),
}

/// Live installed state of a single app on the local host for drift comparison.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveAppState {
    pub canonical_id: String,
    pub source: String,
    pub scope: Option<String>,
    pub trust_tier: Option<TrustTier>,
    pub installed_commit: Option<String>,
    pub permissions: BlueprintPermissions,
    pub addons: Vec<String>,
}

/// Snapshot of live installed workstation state passed to [`audit_drift`].
#[derive(Debug, Clone, Default)]
pub struct LiveSystemState {
    pub installed_apps: BTreeMap<String, LiveAppState>,
    pub installed_cli_tools: BTreeSet<String>,
    pub installed_appimages: BTreeMap<String, String>,
    pub enabled_repos: BTreeMap<String, bool>,
}

/// Source mismatch between blueprint declaration and live installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMismatch {
    pub app_id: String,
    pub desired_source: String,
    pub live_source: String,
}

/// Per-app sandbox permission drift details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDriftEntry {
    pub app_id: String,
    pub missing_filesystems: Vec<String>,
    pub extra_filesystems: Vec<String>,
    pub missing_sockets: Vec<String>,
    pub extra_sockets: Vec<String>,
    pub env_diffs: BTreeMap<String, (Option<String>, Option<String>)>,
}

/// Repository enabled/disabled drift entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDriftEntry {
    pub repo_id: String,
    pub desired_enabled: bool,
    pub live_enabled: Option<bool>,
}

/// Complete drift audit comparing a desired [`Blueprint`] against live workstation state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlueprintDrift {
    pub missing_apps: Vec<BlueprintApp>,
    pub source_mismatches: Vec<SourceMismatch>,
    pub missing_cli_tools: Vec<BlueprintCliTool>,
    pub missing_appimages: Vec<BlueprintAppImage>,
    pub permission_drift: Vec<PermissionDriftEntry>,
    pub repo_drift: Vec<RepoDriftEntry>,
    pub extra_apps: Vec<String>,
    pub security_warnings: Vec<String>,
}

impl BlueprintDrift {
    /// Returns `true` when every declared app, CLI tool, AppImage, permission, and repo matches.
    pub fn is_converged(&self) -> bool {
        self.missing_apps.is_empty()
            && self.source_mismatches.is_empty()
            && self.missing_cli_tools.is_empty()
            && self.missing_appimages.is_empty()
            && self.permission_drift.is_empty()
            && self.repo_drift.is_empty()
    }

    /// Returns `true` when there is zero drift AND zero extra apps or security warnings.
    pub fn is_completely_clean(&self) -> bool {
        self.is_converged() && self.extra_apps.is_empty() && self.security_warnings.is_empty()
    }
}

/// Produce a deterministically sorted canonical copy of a [`Blueprint`] for clean `git diff`.
pub fn canonicalize_blueprint(bp: &Blueprint) -> Blueprint {
    let mut out = bp.clone();

    for app in &mut out.apps {
        app.permissions.filesystems.sort();
        app.permissions.filesystems.dedup();
        app.permissions.sockets.sort();
        app.permissions.sockets.dedup();
        app.addons.sort();
        app.addons.dedup();
    }
    out.apps
        .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.source.cmp(&b.source)));

    out.cli_tools.sort_by(|a, b| a.name.cmp(&b.name));
    out.appimages
        .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.source.cmp(&b.source)));

    out
}

/// Serialize a [`Blueprint`] to deterministic, canonically ordered YAML using `serde-saphyr`.
pub fn to_yaml(bp: &Blueprint) -> Result<String, BlueprintError> {
    let canonical = canonicalize_blueprint(bp);
    let mut out = String::new();
    // Folded block scalars hard-wrap long unbroken values (e.g. Flatpak env PATH/XDG_DATA_DIRS)
    // and YAML folding turns the wrap into a space, corrupting the value on roundtrip.
    // Emit single-line scalars instead so export -> parse -> diff stays lossless.
    let options = serde_saphyr::SerializerOptions {
        prefer_block_scalars: false,
        ..Default::default()
    };
    serde_saphyr::to_fmt_writer_with_options(&mut out, &canonical, options)
        .map_err(|e| BlueprintError::Serialize(e.to_string()))?;
    Ok(out)
}

/// Deserialize a [`Blueprint`] from YAML using pure-Rust `serde-saphyr`.
pub fn from_yaml(yaml: &str) -> Result<Blueprint, BlueprintError> {
    if yaml.len() > MAX_BLUEPRINT_YAML_BYTES {
        return Err(BlueprintError::TooLarge);
    }
    serde_saphyr::from_str(yaml).map_err(|e| BlueprintError::Parse(e.to_string()))
}

/// Validate a [`Blueprint`] for schema integrity and security invariants.
///
/// Returns non-fatal advisory warnings on success, or [`BlueprintError::SecurityViolation`]
/// when a remote blueprint attempts unsafe actions (disabling `verify_sha256`, non-HTTPS
/// AppImage URLs, or granting escape-capable sandbox permissions).
pub fn validate_blueprint(
    bp: &Blueprint,
    origin: BlueprintOrigin,
) -> Result<Vec<String>, BlueprintError> {
    if bp.schema_version != SUPPORTED_BLUEPRINT_SCHEMA_VERSION {
        return Err(BlueprintError::Validation(format!(
            "unsupported schema_version {} (expected {})",
            bp.schema_version, SUPPORTED_BLUEPRINT_SCHEMA_VERSION
        )));
    }
    if bp.name.trim().is_empty() {
        return Err(BlueprintError::Validation(
            "blueprint name must not be empty".to_string(),
        ));
    }

    let mut warnings = Vec::new();
    let mut seen_apps = BTreeSet::new();

    for app in &bp.apps {
        if app.id.trim().is_empty() || app.source.trim().is_empty() {
            return Err(BlueprintError::Validation(
                "blueprint app id and source must not be empty".to_string(),
            ));
        }
        if !seen_apps.insert((app.id.as_str(), app.source.as_str())) {
            return Err(BlueprintError::Validation(format!(
                "duplicate app entry '{}' for source '{}'",
                app.id, app.source
            )));
        }
        if let Some(tier) = app.verify_tier_min
            && !(1..=5).contains(&tier)
        {
            return Err(BlueprintError::Validation(format!(
                "invalid verify_tier_min {tier} for '{}' (must be 1..=5)",
                app.id
            )));
        }

        // Inspect declared static sandbox permission expansions.
        for fs in &app.permissions.filesystems {
            if is_dangerous_filesystem_perm(fs) {
                let msg = format!(
                    "app '{}' requests dangerous host filesystem permission '{}'",
                    app.id, fs
                );
                if origin == BlueprintOrigin::RemoteUri {
                    return Err(BlueprintError::SecurityViolation(msg));
                }
                warnings.push(msg);
            }
        }
        for sock in &app.permissions.sockets {
            if is_dangerous_socket_perm(sock) {
                let msg = format!(
                    "app '{}' requests escape-capable socket permission '{}'",
                    app.id, sock
                );
                if origin == BlueprintOrigin::RemoteUri {
                    return Err(BlueprintError::SecurityViolation(msg));
                }
                warnings.push(msg);
            }
        }
    }

    let mut seen_cli = BTreeSet::new();
    for cli in &bp.cli_tools {
        if !is_safe_identifier(&cli.name) {
            return Err(BlueprintError::Validation(format!(
                "invalid CLI tool name '{}'",
                cli.name
            )));
        }
        if !seen_cli.insert(cli.name.as_str()) {
            return Err(BlueprintError::Validation(format!(
                "duplicate CLI tool entry '{}'",
                cli.name
            )));
        }
    }

    for repo_id in bp.repositories.keys() {
        if !is_safe_identifier(repo_id) {
            return Err(BlueprintError::Validation(format!(
                "invalid repository identifier '{repo_id}'"
            )));
        }
    }

    let mut seen_appimages = BTreeSet::new();
    for img in &bp.appimages {
        if img.name.trim().is_empty() || img.source.trim().is_empty() {
            return Err(BlueprintError::Validation(
                "appimage name and source must not be empty".to_string(),
            ));
        }
        if !seen_appimages.insert(img.name.as_str()) {
            return Err(BlueprintError::Validation(format!(
                "duplicate appimage entry '{}'",
                img.name
            )));
        }
        if !img.verify_sha256 {
            let msg = format!(
                "appimage '{}' disables mandatory verify_sha256 integrity check",
                img.name
            );
            if origin == BlueprintOrigin::RemoteUri {
                return Err(BlueprintError::SecurityViolation(msg));
            }
            warnings.push(msg);
        }
        if origin == BlueprintOrigin::RemoteUri && !img.source.starts_with("https://") {
            return Err(BlueprintError::SecurityViolation(format!(
                "remote blueprint appimage '{}' must use an https:// source URL",
                img.name
            )));
        }
    }

    Ok(warnings)
}

/// Compare a desired [`Blueprint`] against live workstation state and return a structured [`BlueprintDrift`].
pub fn audit_drift(bp: &Blueprint, live: &LiveSystemState) -> BlueprintDrift {
    let bp = canonicalize_blueprint(bp);
    let mut drift = BlueprintDrift::default();

    let mut declared_ids = BTreeSet::new();

    for desired in &bp.apps {
        declared_ids.insert(desired.id.clone());

        for fs in &desired.permissions.filesystems {
            if is_dangerous_filesystem_perm(fs) {
                drift.security_warnings.push(format!(
                    "Blueprint grants dangerous filesystem permission '{}' to '{}'",
                    fs, desired.id
                ));
            }
        }
        for sock in &desired.permissions.sockets {
            if is_dangerous_socket_perm(sock) {
                drift.security_warnings.push(format!(
                    "Blueprint grants escape-capable socket '{}' to '{}'",
                    sock, desired.id
                ));
            }
        }

        let Some(actual) = live.installed_apps.get(&desired.id) else {
            drift.missing_apps.push(desired.clone());
            continue;
        };

        if !actual.source.eq_ignore_ascii_case(&desired.source) {
            drift.source_mismatches.push(SourceMismatch {
                app_id: desired.id.clone(),
                desired_source: desired.source.clone(),
                live_source: actual.source.clone(),
            });
        }

        if let (Some(min_tier), Some(actual_tier)) = (desired.verify_tier_min, actual.trust_tier)
            && actual_tier.as_i64() > i64::from(min_tier)
        {
            drift.security_warnings.push(format!(
                "Installed '{}' has trust tier {} (weaker than blueprint verify_tier_min {})",
                desired.id,
                actual_tier.as_i64(),
                min_tier
            ));
        }

        if let (Some(pinned), Some(live_commit)) = (&desired.pin_commit, &actual.installed_commit)
            && pinned != live_commit
        {
            drift.security_warnings.push(format!(
                "Installed '{}' is at commit '{}' instead of pinned commit '{}'",
                desired.id, live_commit, pinned
            ));
        }

        if let Some(perm_diff) =
            diff_permissions(&desired.id, &desired.permissions, &actual.permissions)
        {
            drift.permission_drift.push(perm_diff);
        }
    }

    for cli in &bp.cli_tools {
        if !live.installed_cli_tools.contains(&cli.name) {
            drift.missing_cli_tools.push(cli.clone());
        }
    }

    for img in &bp.appimages {
        if !img.verify_sha256 {
            drift.security_warnings.push(format!(
                "AppImage '{}' has verify_sha256 disabled",
                img.name
            ));
        }
        if !live.installed_appimages.contains_key(&img.name) {
            drift.missing_appimages.push(img.clone());
        }
    }

    for (repo_id, &desired_enabled) in &bp.repositories {
        let live_enabled = live.enabled_repos.get(repo_id).copied();
        if live_enabled != Some(desired_enabled) {
            drift.repo_drift.push(RepoDriftEntry {
                repo_id: repo_id.clone(),
                desired_enabled,
                live_enabled,
            });
        }
    }

    for live_id in live.installed_apps.keys() {
        if !declared_ids.contains(live_id) {
            drift.extra_apps.push(live_id.clone());
        }
    }

    drift
}

fn diff_permissions(
    app_id: &str,
    desired: &BlueprintPermissions,
    actual: &BlueprintPermissions,
) -> Option<PermissionDriftEntry> {
    let desired_fs: BTreeSet<&str> = desired.filesystems.iter().map(String::as_str).collect();
    let actual_fs: BTreeSet<&str> = actual.filesystems.iter().map(String::as_str).collect();
    let missing_filesystems: Vec<String> = desired_fs
        .difference(&actual_fs)
        .map(|s| (*s).to_string())
        .collect();
    let extra_filesystems: Vec<String> = actual_fs
        .difference(&desired_fs)
        .map(|s| (*s).to_string())
        .collect();

    let desired_sock: BTreeSet<&str> = desired.sockets.iter().map(String::as_str).collect();
    let actual_sock: BTreeSet<&str> = actual.sockets.iter().map(String::as_str).collect();
    let missing_sockets: Vec<String> = desired_sock
        .difference(&actual_sock)
        .map(|s| (*s).to_string())
        .collect();
    let extra_sockets: Vec<String> = actual_sock
        .difference(&desired_sock)
        .map(|s| (*s).to_string())
        .collect();

    let mut env_diffs = BTreeMap::new();
    let all_env_keys: BTreeSet<&String> = desired.env.keys().chain(actual.env.keys()).collect();
    for key in all_env_keys {
        let d = desired.env.get(key).cloned();
        let a = actual.env.get(key).cloned();
        if d != a {
            env_diffs.insert(key.clone(), (d, a));
        }
    }

    if missing_filesystems.is_empty()
        && extra_filesystems.is_empty()
        && missing_sockets.is_empty()
        && extra_sockets.is_empty()
        && env_diffs.is_empty()
    {
        None
    } else {
        Some(PermissionDriftEntry {
            app_id: app_id.to_string(),
            missing_filesystems,
            extra_filesystems,
            missing_sockets,
            extra_sockets,
            env_diffs,
        })
    }
}

fn is_dangerous_filesystem_perm(fs: &str) -> bool {
    let norm = fs.trim().to_ascii_lowercase();
    if norm.starts_with('!') {
        return false;
    }
    matches!(
        norm.as_str(),
        "host" | "host:rw" | "host-os" | "host-os:rw" | "host-etc" | "host-etc:rw" | "/"
    )
}

fn is_dangerous_socket_perm(sock: &str) -> bool {
    let norm = sock.trim().to_ascii_lowercase();
    if norm.starts_with('!') {
        return false;
    }
    matches!(norm.as_str(), "session-bus" | "system-bus")
}

fn is_safe_identifier(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.contains("..")
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'@' | b':')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BlueprintProfile;

    fn sample_blueprint() -> Blueprint {
        let mut repos = BTreeMap::new();
        repos.insert("flathub".to_string(), true);
        repos.insert("fedora-cisco-openh264".to_string(), true);

        let mut env = BTreeMap::new();
        env.insert(
            "ELECTRON_OZONE_PLATFORM_HINT".to_string(),
            "auto".to_string(),
        );

        Blueprint {
            schema_version: 1,
            name: "Fedora Dev Workstation".to_string(),
            profile: BlueprintProfile {
                os_mode: "auto".to_string(),
                soak_days_non_security: 3,
                apply_security_cves_immediately: true,
                prefer_wayland_native: true,
            },
            repositories: repos,
            apps: vec![
                BlueprintApp {
                    id: "org.mozilla.firefox".to_string(),
                    source: "flathub".to_string(),
                    scope: Some("system".to_string()),
                    verify_tier_min: Some(1),
                    pin_commit: None,
                    permissions: BlueprintPermissions {
                        filesystems: vec!["xdg-download".to_string()],
                        sockets: vec!["wayland".to_string(), "pulseaudio".to_string()],
                        env: BTreeMap::new(),
                    },
                    addons: vec!["org.freedesktop.Platform.ffmpeg-full".to_string()],
                },
                BlueprintApp {
                    id: "com.obsproject.Studio".to_string(),
                    source: "flathub".to_string(),
                    scope: Some("system".to_string()),
                    verify_tier_min: Some(1),
                    pin_commit: Some("abc123def456".to_string()),
                    permissions: BlueprintPermissions {
                        filesystems: vec!["xdg-videos".to_string()],
                        sockets: vec!["wayland".to_string()],
                        env,
                    },
                    addons: vec![],
                },
            ],
            cli_tools: vec![
                BlueprintCliTool {
                    name: "ripgrep".to_string(),
                    atomic_backend: Some("homebrew".to_string()),
                },
                BlueprintCliTool {
                    name: "fd-find".to_string(),
                    atomic_backend: Some("homebrew".to_string()),
                },
            ],
            appimages: vec![BlueprintAppImage {
                name: "BambuStudio".to_string(),
                source: "https://github.com/bambulab/BambuStudio/releases/latest".to_string(),
                verify_sha256: true,
                update_strategy: Some("github-release".to_string()),
            }],
        }
    }

    #[test]
    fn deterministic_yaml_round_trip() {
        let bp1 = sample_blueprint();
        let mut bp2 = sample_blueprint();
        bp2.apps.reverse();
        bp2.cli_tools.reverse();

        let yaml1 = to_yaml(&bp1).expect("serialize bp1");
        let yaml2 = to_yaml(&bp2).expect("serialize bp2");
        assert_eq!(yaml1, yaml2, "canonical YAML output must be byte-identical");

        let parsed = from_yaml(&yaml1).expect("deserialize yaml");
        assert_eq!(parsed.name, "Fedora Dev Workstation");
        assert_eq!(parsed.apps.len(), 2);
        assert_eq!(parsed.apps[0].id, "com.obsproject.Studio");
        assert_eq!(parsed.apps[1].id, "org.mozilla.firefox");
        assert_eq!(parsed.cli_tools[0].name, "fd-find");
        assert_eq!(parsed.cli_tools[1].name, "ripgrep");
        assert!(validate_blueprint(&parsed, BlueprintOrigin::RemoteUri).is_ok());
    }

    #[test]
    fn long_env_values_round_trip_exactly() {
        let mut bp = sample_blueprint();
        let long = "/app/share:/usr/share:/usr/share/runtime/share:/run/host/user-share:/run/host/share:/var/lib/flatpak/exports/share:/var/lib/snapd/desktop".to_string();
        bp.apps[0]
            .permissions
            .env
            .insert("XDG_DATA_DIRS".to_string(), long.clone());
        let app_id = bp.apps[0].id.clone();
        let yaml = to_yaml(&bp).expect("serialize");
        let parsed = from_yaml(&yaml).expect("deserialize");
        let app = parsed
            .apps
            .iter()
            .find(|a| a.id == app_id)
            .expect("app present");
        assert_eq!(app.permissions.env.get("XDG_DATA_DIRS"), Some(&long));
    }

    #[test]
    fn remote_uri_rejects_unsafe_sha256_or_host_permissions() {
        let mut bp = sample_blueprint();
        bp.appimages[0].verify_sha256 = false;
        assert!(matches!(
            validate_blueprint(&bp, BlueprintOrigin::RemoteUri),
            Err(BlueprintError::SecurityViolation(_))
        ));
        // Local file warns rather than hard-rejecting
        let warnings = validate_blueprint(&bp, BlueprintOrigin::LocalFile).expect("local ok");
        assert!(!warnings.is_empty());

        let mut bp_escape = sample_blueprint();
        bp_escape.apps[0]
            .permissions
            .filesystems
            .push("host".to_string());
        assert!(matches!(
            validate_blueprint(&bp_escape, BlueprintOrigin::RemoteUri),
            Err(BlueprintError::SecurityViolation(_))
        ));

        let mut bp_bus = sample_blueprint();
        bp_bus.apps[0]
            .permissions
            .sockets
            .push("session-bus".to_string());
        assert!(matches!(
            validate_blueprint(&bp_bus, BlueprintOrigin::RemoteUri),
            Err(BlueprintError::SecurityViolation(_))
        ));
    }

    #[test]
    fn drift_audit_detects_missing_permissions_extra_and_security() {
        let bp = sample_blueprint();
        let mut live = LiveSystemState::default();
        live.enabled_repos.insert("flathub".to_string(), true);
        // fedora-cisco-openh264 intentionally missing -> repo_drift

        live.installed_cli_tools.insert("ripgrep".to_string());
        // fd-find missing -> missing_cli_tools

        live.installed_apps.insert(
            "org.mozilla.firefox".to_string(),
            LiveAppState {
                canonical_id: "org.mozilla.firefox".to_string(),
                source: "flathub".to_string(),
                scope: Some("system".to_string()),
                trust_tier: Some(TrustTier::Tier2VerifiedUpstreamBinary), // weaker than tier 1!
                installed_commit: None,
                permissions: BlueprintPermissions {
                    filesystems: vec!["xdg-download".to_string(), "home".to_string()],
                    sockets: vec!["wayland".to_string()], // missing pulseaudio
                    env: BTreeMap::new(),
                },
                addons: vec![],
            },
        );
        // Extra undeclared app
        live.installed_apps.insert(
            "org.gimp.GIMP".to_string(),
            LiveAppState {
                canonical_id: "org.gimp.GIMP".to_string(),
                source: "fedora".to_string(),
                ..Default::default()
            },
        );

        let drift = audit_drift(&bp, &live);
        assert!(!drift.is_converged());
        assert_eq!(drift.missing_apps.len(), 1);
        assert_eq!(drift.missing_apps[0].id, "com.obsproject.Studio");
        assert_eq!(drift.missing_cli_tools.len(), 1);
        assert_eq!(drift.missing_cli_tools[0].name, "fd-find");
        assert_eq!(drift.missing_appimages.len(), 1);
        assert_eq!(drift.extra_apps, vec!["org.gimp.GIMP"]);
        assert_eq!(drift.permission_drift.len(), 1);
        assert_eq!(drift.permission_drift[0].extra_filesystems, vec!["home"]);
        assert_eq!(
            drift.permission_drift[0].missing_sockets,
            vec!["pulseaudio"]
        );
        assert_eq!(drift.repo_drift.len(), 1);
        assert_eq!(drift.repo_drift[0].repo_id, "fedora-cisco-openh264");
        assert!(
            drift
                .security_warnings
                .iter()
                .any(|w| w.contains("verify_tier_min"))
        );
    }
}
