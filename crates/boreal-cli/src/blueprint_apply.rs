// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete `boreal blueprint apply` convergence engine.
//!
//! Handles local files and remote URIs (`https://...`, `boreal://blueprint/...`),
//! strict remote security enforcement (exit `13` on violation), live drift auditing
//! (`HostProfile` + `FlatpakBackend` + `CatalogDb`), host-mode-aware CLI mapping
//! (`dnf5` on Mutable Fedora vs `homebrew` / `distrobox` on Atomic Fedora),
//! Flatpak permission override convergence, repository toggle admin confirmation,
//! `--dry-run` preview (exit `0`), and `--yes` / interactive confirmation.

use crate::cli::BorealExitCode;
use crate::commands::{
    collect_live_blueprint_and_state, execute_dnf5_transaction, resolve_app_bundle,
    run_sudo_dnf5_cli,
};
use crate::format::{Palette, emit_if_structured, render_table};
use anyhow::{Context, Result, anyhow, bail};
use boreal_backends::{
    DevToolBackend, DevToolsBackend, Dnf5Backend, FlatpakBackend, HostProbe,
    PermissionOverrideDiff, TxRequest,
};
use boreal_core::blueprint::{
    BlueprintDrift, BlueprintError, BlueprintOrigin, MAX_BLUEPRINT_YAML_BYTES, audit_drift,
    from_yaml, validate_blueprint,
};
use boreal_core::i18n::{FluentBundle, FluentValue};
use boreal_core::{
    Blueprint, BorealPaths, CatalogDb, HostMode, HostProfile, InstallScope, SourceKind,
};
use serde::Serialize;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

/// Execution options for [`apply_blueprint`].
#[derive(Debug, Clone, Default)]
pub struct BlueprintApplyOptions {
    pub dry_run: bool,
    pub yes: bool,
    pub json: bool,
    pub yaml: bool,
    pub quiet: bool,
    pub no_color: bool,
}

/// Classified blueprint input source (local filesystem path vs remote URI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlueprintSource {
    LocalPath(PathBuf),
    HttpsUri(String),
    BorealUri { raw: String, resolved_https: String },
}

impl BlueprintSource {
    pub fn origin(&self) -> BlueprintOrigin {
        match self {
            Self::LocalPath(_) => BlueprintOrigin::LocalFile,
            Self::HttpsUri(_) | Self::BorealUri { .. } => BlueprintOrigin::RemoteUri,
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::LocalPath(p) => p.display().to_string(),
            Self::HttpsUri(u) => u.clone(),
            Self::BorealUri { raw, .. } => raw.clone(),
        }
    }
}

/// Failure category separating hard security policy blocks (exit `13`) from I/O/parse errors.
#[derive(Debug)]
pub enum BlueprintPolicyOutcome<T> {
    Allowed(T),
    SecurityBlocked(String),
}

/// Target backend chosen for installing a missing application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppInstallBackend {
    Flatpak,
    Dnf5,
    Homebrew,
    AtomicDeferred,
    UnsupportedDeferred,
}

impl AppInstallBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flatpak => "flatpak",
            Self::Dnf5 => "dnf5",
            Self::Homebrew => "homebrew",
            Self::AtomicDeferred => "atomic-guidance",
            Self::UnsupportedDeferred => "unsupported-guidance",
        }
    }
}

/// Target backend chosen for installing a missing CLI tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliInstallBackend {
    Dnf5,
    Homebrew,
    Distrobox,
    Mise,
    Toolbox,
}

impl CliInstallBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dnf5 => "dnf5",
            Self::Homebrew => "homebrew",
            Self::Distrobox => "distrobox",
            Self::Mise => "mise",
            Self::Toolbox => "toolbox",
        }
    }
}

/// Planned missing application installation.
#[derive(Debug, Clone, Serialize)]
pub struct PlannedAppInstall {
    pub id: String,
    pub source: String,
    pub scope: InstallScope,
    pub backend: AppInstallBackend,
    pub pkg_name: String,
    pub verify_tier_min: Option<u8>,
    pub command_preview: String,
    pub note: Option<String>,
}

/// Planned missing CLI tool installation mapped to Mutable (`dnf5`) vs Atomic (`homebrew`/`distrobox`).
#[derive(Debug, Clone, Serialize)]
pub struct PlannedCliInstall {
    pub name: String,
    pub backend: CliInstallBackend,
    pub atomic_backend_requested: Option<String>,
    pub command_preview: String,
    pub note: String,
}

/// Planned Flatpak user-scoped permission override convergence.
#[derive(Debug, Clone, Serialize)]
pub struct PlannedPermissionOverride {
    pub app_id: String,
    pub diff: PermissionOverrideDiff,
    pub summary: String,
}

/// Planned source migration (e.g. Fedora OCI -> Flathub).
#[derive(Debug, Clone, Serialize)]
pub struct PlannedSourceMigration {
    pub app_id: String,
    pub live_source: String,
    pub desired_source: String,
    pub command_preview: String,
}

/// Planned AppImage integration.
#[derive(Debug, Clone, Serialize)]
pub struct PlannedAppImage {
    pub name: String,
    pub source: String,
    pub verify_sha256: bool,
    pub update_strategy: Option<String>,
}

/// Planned repository enable/disable toggle requiring explicit admin confirmation.
#[derive(Debug, Clone, Serialize)]
pub struct PlannedRepoToggle {
    pub repo_id: String,
    pub live_enabled: Option<bool>,
    pub desired_enabled: bool,
    pub is_flatpak_remote: bool,
    pub requires_admin_confirmation: bool,
    pub command_preview: String,
}

/// Complete, structured convergence plan produced from a validated [`Blueprint`] and live state.
#[derive(Debug, Clone, Serialize)]
pub struct ConvergencePlan {
    pub blueprint_name: String,
    pub source_label: String,
    pub origin: String,
    pub host_mode: HostMode,
    pub is_atomic: bool,
    pub converged: bool,
    pub total_actions: usize,
    pub app_installs: Vec<PlannedAppInstall>,
    pub cli_installs: Vec<PlannedCliInstall>,
    pub permission_overrides: Vec<PlannedPermissionOverride>,
    pub source_migrations: Vec<PlannedSourceMigration>,
    pub appimages: Vec<PlannedAppImage>,
    pub repo_toggles: Vec<PlannedRepoToggle>,
    pub validation_warnings: Vec<String>,
    pub security_warnings: Vec<String>,
}

/// Classify whether `file_or_uri` is a local path or a remote Blueprint URI.
///
/// Accepts:
/// - Local filesystem paths (`./workstation.yaml`, `/etc/boreal/bp.yaml`)
/// - `https://...` remote URIs (enforced `BlueprintOrigin::RemoteUri`)
/// - `boreal://blueprint/...` deep-link URIs (enforced `BlueprintOrigin::RemoteUri`)
///
/// Hard-blocks insecure plaintext URI schemes (`http://`, `ftp://`, etc.) with
/// [`BlueprintPolicyOutcome::SecurityBlocked`].
pub fn classify_blueprint_source(
    file_or_uri: &str,
) -> Result<BlueprintPolicyOutcome<BlueprintSource>> {
    let trimmed = file_or_uri.trim();
    if trimmed.is_empty() {
        bail!("blueprint file path or URI must not be empty");
    }

    if let Some(rest) = trimmed.strip_prefix("boreal://") {
        let Some(bp_path) = rest.strip_prefix("blueprint/") else {
            return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
                "unsupported boreal:// URI '{trimmed}'; only 'boreal://blueprint/...' is permitted"
            )));
        };
        let bp_path = bp_path.trim_start_matches('/');
        if bp_path.is_empty()
            || bp_path.contains("..")
            || bp_path.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
                "invalid or unsafe boreal://blueprint URI '{trimmed}'"
            )));
        }
        // Resolve `boreal://blueprint/<host>/<path>` (if first segment contains '.') or
        // official registry path `boreal://blueprint/<org>/<name>` -> HTTPS.
        let first_seg = bp_path.split('/').next().unwrap_or("");
        let resolved_https = if first_seg.contains('.') && bp_path.contains('/') {
            format!("https://{bp_path}")
        } else {
            format!("https://blueprints.boreal.linux/{bp_path}")
        };
        return Ok(BlueprintPolicyOutcome::Allowed(
            BlueprintSource::BorealUri {
                raw: trimmed.to_string(),
                resolved_https,
            },
        ));
    }

    if trimmed.starts_with("https://") {
        if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
                "malformed remote blueprint URI '{trimmed}'"
            )));
        }
        return Ok(BlueprintPolicyOutcome::Allowed(BlueprintSource::HttpsUri(
            trimmed.to_string(),
        )));
    }

    if trimmed.starts_with("http://") {
        return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
            "plaintext http:// remote blueprints are forbidden; use https:// instead ('{trimmed}')"
        )));
    }

    if trimmed.contains("://") {
        return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
            "unsupported remote blueprint URI scheme in '{trimmed}'; only https:// and boreal://blueprint/ are allowed"
        )));
    }

    Ok(BlueprintPolicyOutcome::Allowed(BlueprintSource::LocalPath(
        PathBuf::from(trimmed),
    )))
}

/// Strictly parse and validate a Blueprint YAML string against both `boreal-core`'s
/// [`validate_blueprint`] and defense-in-depth remote static-permission / escape rules.
pub fn parse_and_validate_blueprint(
    raw_yaml: &str,
    origin: BlueprintOrigin,
) -> Result<BlueprintPolicyOutcome<(Blueprint, Vec<String>)>> {
    if raw_yaml.len() > MAX_BLUEPRINT_YAML_BYTES {
        return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
            "blueprint YAML exceeds maximum allowed size ({MAX_BLUEPRINT_YAML_BYTES} bytes)"
        )));
    }

    // Defense-in-depth scan of raw YAML directives for remote blueprints (catches CLI-flag style
    // `--filesystem=host`, `--talk-name=org.freedesktop.Flatpak`, `--socket=system-bus`, or
    // unknown-field D-Bus escape grants before deserialization silently drops unknown keys).
    let extra_findings = scan_dangerous_permission_directives(raw_yaml);
    if origin == BlueprintOrigin::RemoteUri && !extra_findings.is_empty() {
        return Ok(BlueprintPolicyOutcome::SecurityBlocked(
            extra_findings.join("; "),
        ));
    }

    let bp = match from_yaml(raw_yaml) {
        Ok(bp) => bp,
        Err(BlueprintError::TooLarge) => {
            return Ok(BlueprintPolicyOutcome::SecurityBlocked(
                BlueprintError::TooLarge.to_string(),
            ));
        }
        Err(e) => return Err(e.into()),
    };

    let mut warnings = match validate_blueprint(&bp, origin) {
        Ok(w) => w,
        Err(BlueprintError::SecurityViolation(msg)) => {
            return Ok(BlueprintPolicyOutcome::SecurityBlocked(msg));
        }
        Err(e) => return Err(e.into()),
    };

    // Inspect parsed permissions for flag-prefixed or D-Bus escape tokens that bypass bare names.
    for app in &bp.apps {
        for fs in &app.permissions.filesystems {
            if is_flag_prefixed_dangerous_perm(fs) {
                let msg = format!(
                    "app '{}' requests dangerous static filesystem expansion '{}'",
                    app.id, fs
                );
                if origin == BlueprintOrigin::RemoteUri {
                    return Ok(BlueprintPolicyOutcome::SecurityBlocked(msg));
                }
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
            }
        }
        for sock in &app.permissions.sockets {
            if is_flag_prefixed_dangerous_perm(sock) {
                let msg = format!(
                    "app '{}' requests dangerous static socket/bus permission '{}'",
                    app.id, sock
                );
                if origin == BlueprintOrigin::RemoteUri {
                    return Ok(BlueprintPolicyOutcome::SecurityBlocked(msg));
                }
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
            }
        }
    }

    for finding in extra_findings {
        if !warnings.contains(&finding) {
            warnings.push(finding);
        }
    }

    Ok(BlueprintPolicyOutcome::Allowed((bp, warnings)))
}

fn scan_dangerous_permission_directives(raw_yaml: &str) -> Vec<String> {
    let mut findings = Vec::new();
    const FORBIDDEN_PATTERNS: &[(&str, &str)] = &[
        (
            "--filesystem=host",
            "dangerous host filesystem expansion (--filesystem=host)",
        ),
        (
            "--filesystem=host-os",
            "dangerous host OS filesystem expansion (--filesystem=host-os)",
        ),
        (
            "--filesystem=/",
            "root filesystem expansion (--filesystem=/)",
        ),
        (
            "--socket=system-bus",
            "escape-capable D-Bus socket (--socket=system-bus)",
        ),
        (
            "--socket=session-bus",
            "escape-capable D-Bus socket (--socket=session-bus)",
        ),
        (
            "--talk-name=org.freedesktop.flatpak",
            "sandbox-escape D-Bus interface (--talk-name=org.freedesktop.Flatpak)",
        ),
        (
            "--talk-name=org.freedesktop.systemd1",
            "sandbox-escape D-Bus interface (--talk-name=org.freedesktop.systemd1)",
        ),
        (
            "--talk-name=org.freedesktop.dbus",
            "sandbox-escape D-Bus interface (--talk-name=org.freedesktop.DBus)",
        ),
        (
            "org.freedesktop.flatpak",
            "sandbox-escape D-Bus interface (org.freedesktop.Flatpak)",
        ),
        (
            "org.freedesktop.systemd1",
            "sandbox-escape D-Bus interface (org.freedesktop.systemd1)",
        ),
    ];

    for raw_line in raw_yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        // Allow explicit negations such as `--nofilesystem=host`, `--no-talk-name=...`, `!host`
        if lower.contains("--nofilesystem")
            || lower.contains("--no-filesystem")
            || lower.contains("--nosocket")
            || lower.contains("--no-socket")
            || lower.contains("--no-talk-name")
            || lower.contains("!org.freedesktop.")
        {
            continue;
        }
        for &(pat, desc) in FORBIDDEN_PATTERNS {
            if lower.contains(pat) {
                let msg = format!("blueprint requests {desc}");
                if !findings.contains(&msg) {
                    findings.push(msg);
                }
            }
        }
    }
    findings
}

fn is_flag_prefixed_dangerous_perm(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.starts_with('!') || norm.starts_with("--no") {
        return false;
    }
    let stripped = norm
        .strip_prefix("--filesystem=")
        .or_else(|| norm.strip_prefix("--socket="))
        .or_else(|| norm.strip_prefix("--talk-name="))
        .or_else(|| norm.strip_prefix("--own-name="))
        .unwrap_or(&norm);

    matches!(
        stripped,
        "host"
            | "host:rw"
            | "host-os"
            | "host-os:rw"
            | "host-etc"
            | "host-etc:rw"
            | "/"
            | "system-bus"
            | "session-bus"
            | "org.freedesktop.flatpak"
            | "org.freedesktop.systemd1"
            | "org.freedesktop.dbus"
            | "*"
    ) || stripped.starts_with("org.freedesktop.flatpak.")
        || stripped.starts_with("org.freedesktop.systemd1.")
}

/// Build a host-aware [`ConvergencePlan`] from a validated [`Blueprint`], its [`BlueprintDrift`],
/// the detected [`HostProfile`], optional [`CatalogDb`], and known Flatpak remote IDs.
pub fn build_convergence_plan(
    bp: &Blueprint,
    source: &BlueprintSource,
    drift: &BlueprintDrift,
    host: &HostProfile,
    catalog: Option<&CatalogDb>,
    flatpak_remotes: &[String],
    validation_warnings: Vec<String>,
) -> ConvergencePlan {
    let source_label = source.display_label();
    let origin = source.origin();
    let is_atomic = host.mode.is_atomic();

    let mut security_warnings = drift.security_warnings.clone();

    // 1. Missing applications (Flatpak vs RPM vs Atomic guidance)
    let mut app_installs = Vec::with_capacity(drift.missing_apps.len());
    for app in &drift.missing_apps {
        let scope = app
            .scope
            .as_deref()
            .map(InstallScope::parse_str)
            .unwrap_or(InstallScope::System);

        let mut pkg_name = app.id.clone();
        let mut catalog_kind: Option<SourceKind> = None;

        if let Some(db) = catalog
            && let Ok(bundle) = resolve_app_bundle(db, &app.id)
        {
            if let Some(min_tier) = app.verify_tier_min
                && bundle.trust.provenance.as_i64() > i64::from(min_tier)
            {
                security_warnings.push(format!(
                    "Catalog entry '{}' has trust tier {} (weaker than blueprint verify_tier_min {})",
                    app.id,
                    bundle.trust.provenance.as_i64(),
                    min_tier
                ));
            }
            if let Some(pkg) = bundle
                .packages
                .iter()
                .find(|p| p.origin.eq_ignore_ascii_case(&app.source))
                .or_else(|| bundle.packages.first())
            {
                catalog_kind = Some(pkg.source_kind);
                pkg_name = pkg.pkg_name.clone();
            }
        }

        let is_flatpak = catalog_kind == Some(SourceKind::Flatpak)
            || app.source.eq_ignore_ascii_case("flathub")
            || app.source.eq_ignore_ascii_case("fedora-oci")
            || app.source.eq_ignore_ascii_case("flatpak")
            || (app.source.eq_ignore_ascii_case("fedora") && app.id.split('.').count() >= 3);

        let is_homebrew = catalog_kind == Some(SourceKind::Homebrew)
            || app.source.eq_ignore_ascii_case("homebrew")
            || app.source.eq_ignore_ascii_case("brew");

        let (backend, command_preview, note) = if is_flatpak {
            let scope_flag = if scope == InstallScope::User {
                "--user"
            } else {
                "--system"
            };
            (
                AppInstallBackend::Flatpak,
                format!(
                    "flatpak install {scope_flag} -y {} {}",
                    app.source, pkg_name
                ),
                None,
            )
        } else if is_homebrew {
            (
                AppInstallBackend::Homebrew,
                format!("brew install {pkg_name}"),
                None,
            )
        } else if is_atomic {
            (
                AppInstallBackend::AtomicDeferred,
                format!(
                    "boreal install {} --source flathub (or --atomic-layer)",
                    app.id
                ),
                Some(format!(
                    "Atomic host ({:?}): avoiding automatic host RPM layering for '{}'",
                    host.mode, pkg_name
                )),
            )
        } else if host.mode == HostMode::Unsupported {
            (
                AppInstallBackend::UnsupportedDeferred,
                format!(
                    "boreal install {} --source flathub (or use your distro package manager)",
                    app.id
                ),
                Some(format!(
                    "Non-Fedora host: RPM/dnf5 backend is unavailable for '{}'; use Flatpak, AppImage, Homebrew, or your distro package manager",
                    pkg_name
                )),
            )
        } else {
            (
                AppInstallBackend::Dnf5,
                format!("dnf5 install -y {pkg_name}"),
                None,
            )
        };

        app_installs.push(PlannedAppInstall {
            id: app.id.clone(),
            source: app.source.clone(),
            scope,
            backend,
            pkg_name,
            verify_tier_min: app.verify_tier_min,
            command_preview,
            note,
        });
    }

    // 2. Missing CLI tools mapped automatically to Mutable (`dnf5`) vs Atomic (`homebrew`/`distrobox`)
    let mut cli_installs = Vec::with_capacity(drift.missing_cli_tools.len());
    for tool in &drift.missing_cli_tools {
        let (backend, command_preview, note) = map_cli_tool_for_host(tool, host, is_atomic);
        cli_installs.push(PlannedCliInstall {
            name: tool.name.clone(),
            backend,
            atomic_backend_requested: tool.atomic_backend.clone(),
            command_preview,
            note,
        });
    }

    // 3. Flatpak permission overrides to converge via `FlatpakBackend::set_user_override`
    let mut permission_overrides = Vec::with_capacity(drift.permission_drift.len());
    for p in &drift.permission_drift {
        let mut diff = PermissionOverrideDiff {
            filesystems_add: p.missing_filesystems.clone(),
            filesystems_remove: p.extra_filesystems.clone(),
            sockets_add: p.missing_sockets.clone(),
            sockets_remove: p.extra_sockets.clone(),
            ..Default::default()
        };
        let mut summary_parts = Vec::new();
        if !p.missing_filesystems.is_empty() {
            summary_parts.push(format!("+fs({})", p.missing_filesystems.join(",")));
        }
        if !p.extra_filesystems.is_empty() {
            summary_parts.push(format!("-fs({})", p.extra_filesystems.join(",")));
        }
        if !p.missing_sockets.is_empty() {
            summary_parts.push(format!("+sock({})", p.missing_sockets.join(",")));
        }
        if !p.extra_sockets.is_empty() {
            summary_parts.push(format!("-sock({})", p.extra_sockets.join(",")));
        }
        for (k, (desired, _actual)) in &p.env_diffs {
            if let Some(v) = desired {
                diff.env_set.insert(k.clone(), v.clone());
                summary_parts.push(format!("+env({k}={v})"));
            } else {
                diff.env_unset.push(k.clone());
                summary_parts.push(format!("-env({k})"));
            }
        }
        permission_overrides.push(PlannedPermissionOverride {
            app_id: p.app_id.clone(),
            diff,
            summary: summary_parts.join(" "),
        });
    }

    // 4. Source mismatches (zero-data-loss migration recommendations)
    let source_migrations: Vec<PlannedSourceMigration> = drift
        .source_mismatches
        .iter()
        .map(|m| PlannedSourceMigration {
            app_id: m.app_id.clone(),
            live_source: m.live_source.clone(),
            desired_source: m.desired_source.clone(),
            command_preview: format!("boreal migrate {} --to {}", m.app_id, m.desired_source),
        })
        .collect();

    // 5. Missing AppImages
    let appimages: Vec<PlannedAppImage> = drift
        .missing_appimages
        .iter()
        .map(|a| PlannedAppImage {
            name: a.name.clone(),
            source: a.source.clone(),
            verify_sha256: a.verify_sha256,
            update_strategy: a.update_strategy.clone(),
        })
        .collect();

    // 6. Repository toggles (always require explicit admin confirmation!)
    let repo_toggles: Vec<PlannedRepoToggle> = drift
        .repo_drift
        .iter()
        .map(|r| {
            let is_fp = flatpak_remotes
                .iter()
                .any(|rem| rem.eq_ignore_ascii_case(&r.repo_id))
                || r.repo_id.eq_ignore_ascii_case("flathub")
                || r.repo_id.eq_ignore_ascii_case("flathub-beta");
            let command_preview = if is_fp {
                if r.desired_enabled {
                    format!("flatpak remote-modify --enable {}", r.repo_id)
                } else {
                    format!("flatpak remote-modify --disable {}", r.repo_id)
                }
            } else if r.desired_enabled {
                format!("sudo dnf5 config-manager setopt {}.enabled=1", r.repo_id)
            } else {
                format!("sudo dnf5 config-manager setopt {}.enabled=0", r.repo_id)
            };
            PlannedRepoToggle {
                repo_id: r.repo_id.clone(),
                live_enabled: r.live_enabled,
                desired_enabled: r.desired_enabled,
                is_flatpak_remote: is_fp,
                requires_admin_confirmation: true,
                command_preview,
            }
        })
        .collect();

    let total_actions = app_installs.len()
        + cli_installs.len()
        + permission_overrides.len()
        + source_migrations.len()
        + appimages.len()
        + repo_toggles.len();

    ConvergencePlan {
        blueprint_name: bp.name.clone(),
        source_label,
        origin: match origin {
            BlueprintOrigin::LocalFile => "local".to_string(),
            BlueprintOrigin::RemoteUri => "remote".to_string(),
        },
        host_mode: host.mode,
        is_atomic,
        converged: drift.is_converged(),
        total_actions,
        app_installs,
        cli_installs,
        permission_overrides,
        source_migrations,
        appimages,
        repo_toggles,
        validation_warnings,
        security_warnings,
    }
}

fn map_cli_tool_for_host(
    tool: &boreal_core::BlueprintCliTool,
    host: &HostProfile,
    is_atomic: bool,
) -> (CliInstallBackend, String, String) {
    let requested = tool
        .atomic_backend
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    if host.mode == HostMode::Unsupported {
        // Non-Fedora host: never assume dnf5/RPM; prefer user-requested safe managers
        // or Homebrew guidance.
        return match requested.as_deref() {
            Some("mise") => (
                CliInstallBackend::Mise,
                format!("mise use -g {}", tool.name),
                "Non-Fedora host -> mise tool manager".to_string(),
            ),
            Some("distrobox") if host.has_distrobox => (
                CliInstallBackend::Distrobox,
                format!("distrobox enter -- sudo dnf5 install -y {}", tool.name),
                "Non-Fedora host -> Distrobox container".to_string(),
            ),
            _ => (
                CliInstallBackend::Homebrew,
                format!("brew install {}", tool.name),
                "Non-Fedora host -> Homebrew recommended (RPM/dnf5 unavailable)".to_string(),
            ),
        };
    }

    if !is_atomic {
        return (
            CliInstallBackend::Dnf5,
            format!("dnf5 install -y {}", tool.name),
            "Mutable Fedora -> native dnf5 package".to_string(),
        );
    }

    // Atomic Fedora (Silverblue / Kinoite / bootc / Universal Blue): honor `atomic_backend`!
    match requested.as_deref() {
        Some("homebrew") | Some("brew") => (
            CliInstallBackend::Homebrew,
            format!("brew install {}", tool.name),
            "Atomic Fedora -> Homebrew (blueprint atomic_backend)".to_string(),
        ),
        Some("distrobox") => (
            CliInstallBackend::Distrobox,
            format!("distrobox enter -- sudo dnf5 install -y {}", tool.name),
            "Atomic Fedora -> Distrobox container (blueprint atomic_backend)".to_string(),
        ),
        Some("mise") => (
            CliInstallBackend::Mise,
            format!("mise use -g {}", tool.name),
            "Atomic Fedora -> mise tool manager (blueprint atomic_backend)".to_string(),
        ),
        Some("toolbox") | Some("toolbx") => (
            CliInstallBackend::Toolbox,
            format!("toolbox run sudo dnf5 install -y {}", tool.name),
            "Atomic Fedora -> Toolbx container (blueprint atomic_backend)".to_string(),
        ),
        _ => {
            if host.has_homebrew {
                (
                    CliInstallBackend::Homebrew,
                    format!("brew install {}", tool.name),
                    "Atomic Fedora -> Homebrew (auto-selected; avoids host RPM layering)"
                        .to_string(),
                )
            } else if host.has_distrobox {
                (
                    CliInstallBackend::Distrobox,
                    format!("distrobox enter -- sudo dnf5 install -y {}", tool.name),
                    "Atomic Fedora -> Distrobox (auto-selected; avoids host RPM layering)"
                        .to_string(),
                )
            } else {
                (
                    CliInstallBackend::Homebrew,
                    format!("brew install {}", tool.name),
                    "Atomic Fedora -> Homebrew recommended (avoids host RPM layering)".to_string(),
                )
            }
        }
    }
}

/// Render a human-readable convergence plan with ANSI styling (honoring `--no-color`).
pub fn render_convergence_plan(plan: &ConvergencePlan, palette: &Palette, dry_run: bool) -> String {
    let bundle = FluentBundle::bundled_en_us();
    let mut out = String::new();

    if dry_run {
        out.push_str(&format!(
            "{} {}\n",
            palette.bold_cyan("DRY-RUN:"),
            bundle.get("dry-run-banner")
        ));
    }

    let drift_summary = bundle.format(
        "blueprint-drift-count",
        &[("count", FluentValue::from(plan.total_actions))],
    );
    out.push_str(&format!(
        "{} {} [{} · {:?}] — {}\n",
        palette.bold_cyan("CONVERGENCE PLAN:"),
        palette.bold(&plan.blueprint_name),
        plan.origin,
        plan.host_mode,
        drift_summary
    ));

    if !plan.app_installs.is_empty() {
        out.push_str(&format!(
            "\n{} ({}):\n",
            palette.bold("1. Missing Applications"),
            plan.app_installs.len()
        ));
        let headers = ["APP ID", "SOURCE", "BACKEND", "SCOPE", "PLANNED ACTION"];
        let rows: Vec<Vec<String>> = plan
            .app_installs
            .iter()
            .map(|a| {
                vec![
                    a.id.clone(),
                    a.source.clone(),
                    a.backend.as_str().to_string(),
                    a.scope.as_str().to_string(),
                    a.command_preview.clone(),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, palette));
        for a in &plan.app_installs {
            if let Some(note) = &a.note {
                out.push_str(&format!("   {} {note}\n", palette.yellow("Note:")));
            }
        }
    }

    if !plan.cli_installs.is_empty() {
        out.push_str(&format!(
            "\n{} ({}):\n",
            palette.bold("2. Missing CLI Tools"),
            plan.cli_installs.len()
        ));
        let headers = ["CLI TOOL", "BACKEND", "PLANNED COMMAND", "ROUTING"];
        let rows: Vec<Vec<String>> = plan
            .cli_installs
            .iter()
            .map(|c| {
                vec![
                    c.name.clone(),
                    c.backend.as_str().to_string(),
                    c.command_preview.clone(),
                    c.note.clone(),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, palette));
    }

    if !plan.permission_overrides.is_empty() {
        out.push_str(&format!(
            "\n{} ({}):\n",
            palette.bold("3. Flatpak Permission Overrides"),
            plan.permission_overrides.len()
        ));
        for p in &plan.permission_overrides {
            out.push_str(&format!(
                "  ~ {} -> {}\n",
                palette.cyan(&p.app_id),
                p.summary
            ));
        }
    }

    if !plan.source_migrations.is_empty() {
        out.push_str(&format!(
            "\n{} ({}):\n",
            palette.bold("4. Source Migrations (Zero-Data-Loss)"),
            plan.source_migrations.len()
        ));
        for m in &plan.source_migrations {
            out.push_str(&format!(
                "  ~ {}: '{}' -> '{}'  ({})\n",
                m.app_id, m.live_source, m.desired_source, m.command_preview
            ));
        }
    }

    if !plan.appimages.is_empty() {
        out.push_str(&format!(
            "\n{} ({}):\n",
            palette.bold("5. Missing AppImages"),
            plan.appimages.len()
        ));
        for img in &plan.appimages {
            out.push_str(&format!(
                "  + {} ({}, verify_sha256={})\n",
                img.name, img.source, img.verify_sha256
            ));
        }
    }

    if !plan.repo_toggles.is_empty() {
        out.push_str(&format!(
            "\n{} ({}) {}:\n",
            palette.bold("6. Repository Toggles"),
            plan.repo_toggles.len(),
            palette.bold_yellow("[EXPLICIT ADMIN CONFIRMATION REQUIRED]")
        ));
        let headers = ["REPOSITORY", "LIVE", "DESIRED", "ADMIN COMMAND"];
        let rows: Vec<Vec<String>> = plan
            .repo_toggles
            .iter()
            .map(|r| {
                let live_str = match r.live_enabled {
                    Some(true) => "enabled",
                    Some(false) => "disabled",
                    None => "absent",
                };
                let des_str = if r.desired_enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                vec![
                    r.repo_id.clone(),
                    live_str.to_string(),
                    des_str.to_string(),
                    r.command_preview.clone(),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, palette));
    }

    for w in plan
        .validation_warnings
        .iter()
        .chain(plan.security_warnings.iter())
    {
        out.push_str(&format!("  {} {w}\n", palette.bold_yellow("Warning:")));
    }

    out
}

/// Full `boreal blueprint apply` entrypoint wired from `commands.rs`.
pub async fn apply_blueprint(
    file_or_uri: &str,
    opts: &BlueprintApplyOptions,
    paths: &BorealPaths,
) -> Result<BorealExitCode> {
    let palette = Palette::new(opts.no_color);

    // 1. Classify local file vs remote URI (`https://`, `boreal://blueprint/...`)
    let source = match classify_blueprint_source(file_or_uri)? {
        BlueprintPolicyOutcome::Allowed(src) => src,
        BlueprintPolicyOutcome::SecurityBlocked(reason) => {
            return emit_security_block(&reason, opts, &palette);
        }
    };

    // 2. Load YAML bytes (enforcing HTTPS + 4 MiB ceiling on remote URIs)
    let raw_yaml = match load_blueprint_yaml(&source).await? {
        BlueprintPolicyOutcome::Allowed(yaml) => yaml,
        BlueprintPolicyOutcome::SecurityBlocked(reason) => {
            return emit_security_block(&reason, opts, &palette);
        }
    };

    // 3. Parse + strict remote security validation (`verify_sha256`, HTTPS AppImage, escape perms)
    let (bp, val_warnings) = match parse_and_validate_blueprint(&raw_yaml, source.origin())? {
        BlueprintPolicyOutcome::Allowed(v) => v,
        BlueprintPolicyOutcome::SecurityBlocked(reason) => {
            return emit_security_block(&reason, opts, &palette);
        }
    };

    // 4. Probe live workstation state (`HostProfile` + `FlatpakBackend` + `CatalogDb`) and audit drift
    let host = HostProbe::detect().await;
    let (_live_bp, live) = collect_live_blueprint_and_state(paths, None).await;
    let fp = FlatpakBackend::new();
    let flatpak_remotes: Vec<String> = fp
        .list_remotes_sync()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let catalog = CatalogDb::open_current(paths).ok();
    let drift = audit_drift(&bp, &live);

    let plan = build_convergence_plan(
        &bp,
        &source,
        &drift,
        &host,
        catalog.as_ref(),
        &flatpak_remotes,
        val_warnings,
    );

    if plan.converged {
        if emit_if_structured(
            &serde_json::json!({
                "blueprint": plan.blueprint_name,
                "origin": plan.origin,
                "converged": true,
                "dry_run": opts.dry_run,
                "applied": 0,
            }),
            opts.json,
            opts.yaml,
        )? {
            return Ok(BorealExitCode::Success);
        }
        if !opts.quiet {
            println!(
                "{} Workstation already matches blueprint '{}'.",
                palette.bold_green("CONVERGED:"),
                plan.blueprint_name
            );
        }
        return Ok(BorealExitCode::Success);
    }

    // 5. `--dry-run`: render full convergence plan and exit `0` cleanly without mutating the system!
    if opts.dry_run {
        if emit_if_structured(
            &serde_json::json!({
                "blueprint": plan.blueprint_name,
                "dry_run": true,
                "converged": false,
                "plan": plan,
            }),
            opts.json,
            opts.yaml,
        )? {
            return Ok(BorealExitCode::Success);
        }
        if !opts.quiet {
            print!("{}", render_convergence_plan(&plan, &palette, true));
        }
        return Ok(BorealExitCode::Success);
    }

    // 6. Live execution: display plan and check `--yes` vs interactive confirmation
    if !opts.json && !opts.yaml && !opts.quiet {
        print!("{}", render_convergence_plan(&plan, &palette, false));
    }

    if !opts.yes {
        if !std::io::stdin().is_terminal() {
            let msg = "Refusing to mutate workstation without interactive terminal or `--yes`. Re-run with `--dry-run` to preview or `--yes` to apply.";
            if emit_if_structured(
                &serde_json::json!({
                    "blueprint": plan.blueprint_name,
                    "confirmed": false,
                    "message": msg,
                    "plan": plan,
                }),
                opts.json,
                opts.yaml,
            )? {
                return Ok(BorealExitCode::Success);
            }
            println!("\n{} {msg}", palette.bold_yellow("CONFIRMATION REQUIRED:"));
            return Ok(BorealExitCode::Success);
        }
        if !prompt_yes_no("Proceed with convergence plan? [y/N]: ")? {
            println!("{} Aborted by user.", palette.yellow("CANCELED:"));
            return Ok(BorealExitCode::Success);
        }
    }

    // Separate explicit admin confirmation gate for repository toggles
    let apply_repo_toggles = if plan.repo_toggles.is_empty() {
        false
    } else if opts.yes {
        true
    } else {
        prompt_yes_no(
            "Apply repository enable/disable toggles (requires administrator privileges)? [y/N]: ",
        )?
    };

    // 7. Execute convergence steps
    let report = execute_convergence_plan(&plan, &fp, apply_repo_toggles).await?;

    if emit_if_structured(&report, opts.json, opts.yaml)? {
        return Ok(BorealExitCode::Success);
    }

    if !opts.quiet {
        println!(
            "\n{} Blueprint '{}':",
            palette.bold_green("APPLIED:"),
            plan.blueprint_name
        );
        for item in &report.applied {
            println!("  ✓ {item}");
        }
        for item in &report.deferred {
            println!("  • {item}");
        }
    }

    Ok(BorealExitCode::Success)
}

#[derive(Debug, Clone, Serialize)]
pub struct ConvergenceExecutionReport {
    pub blueprint: String,
    pub applied: Vec<String>,
    pub deferred: Vec<String>,
}

async fn execute_convergence_plan(
    plan: &ConvergencePlan,
    fp: &FlatpakBackend,
    apply_repo_toggles: bool,
) -> Result<ConvergenceExecutionReport> {
    let dev = DevToolsBackend::new();
    let mut applied = Vec::new();
    let mut deferred = Vec::new();
    let mut dnf5_batch: Vec<String> = Vec::new();

    // 1. Missing applications
    for app in &plan.app_installs {
        match app.backend {
            AppInstallBackend::Flatpak => {
                fp.install(app.scope, &app.source, &app.pkg_name).await?;
                applied.push(format!(
                    "Installed Flatpak {} from '{}' (scope: {})",
                    app.pkg_name,
                    app.source,
                    app.scope.as_str()
                ));
            }
            AppInstallBackend::Dnf5 => {
                dnf5_batch.push(app.pkg_name.clone());
            }
            AppInstallBackend::Homebrew => {
                dev.install_tool("homebrew", &app.pkg_name).await?;
                applied.push(format!("Installed Homebrew app {}", app.pkg_name));
            }
            AppInstallBackend::AtomicDeferred => {
                deferred.push(format!(
                    "Atomic host skipped RPM layering for '{}': {}",
                    app.id, app.command_preview
                ));
            }
            AppInstallBackend::UnsupportedDeferred => {
                deferred.push(format!(
                    "Non-Fedora host skipped RPM install for '{}': {}",
                    app.id, app.command_preview
                ));
            }
        }
    }

    // 2. Missing CLI tools (Mutable `dnf5` vs Atomic `homebrew`/`distrobox`/`mise`)
    for cli in &plan.cli_installs {
        match cli.backend {
            CliInstallBackend::Dnf5 => {
                dnf5_batch.push(cli.name.clone());
            }
            CliInstallBackend::Homebrew => {
                dev.install_tool("homebrew", &cli.name).await?;
                applied.push(format!("Installed CLI tool '{}' via homebrew", cli.name));
            }
            CliInstallBackend::Mise => {
                dev.install_tool("mise", &cli.name).await?;
                applied.push(format!("Installed CLI tool '{}' via mise", cli.name));
            }
            CliInstallBackend::Distrobox => {
                let out = tokio::process::Command::new("distrobox")
                    .args([
                        "enter", "--", "sudo", "dnf5", "install", "-y", "--", &cli.name,
                    ])
                    .output()
                    .await
                    .context("failed to invoke distrobox for CLI tool install")?;
                if out.status.success() {
                    applied.push(format!("Installed CLI tool '{}' via distrobox", cli.name));
                } else {
                    deferred.push(format!(
                        "Distrobox install for '{}' failed: {}",
                        cli.name,
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
            CliInstallBackend::Toolbox => {
                let out = tokio::process::Command::new("toolbox")
                    .args(["run", "sudo", "dnf5", "install", "-y", "--", &cli.name])
                    .output()
                    .await
                    .context("failed to invoke toolbox for CLI tool install")?;
                if out.status.success() {
                    applied.push(format!("Installed CLI tool '{}' via toolbox", cli.name));
                } else {
                    deferred.push(format!(
                        "Toolbox install for '{}' failed: {}",
                        cli.name,
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
        }
    }

    // Execute batched DNF5 RPM installs in one transaction on Mutable Fedora
    if !dnf5_batch.is_empty() {
        dnf5_batch.sort();
        dnf5_batch.dedup();
        let dnf = Dnf5Backend::new();
        let req = TxRequest::install(dnf5_batch.clone());
        execute_dnf5_transaction(&dnf, &req).await?;
        applied.push(format!(
            "Installed {} RPM package(s) via dnf5: {}",
            dnf5_batch.len(),
            dnf5_batch.join(", ")
        ));
    }

    // 3. Flatpak permission overrides (`FlatpakBackend::set_user_override`)
    for perm in &plan.permission_overrides {
        fp.set_user_override(&perm.app_id, &perm.diff)?;
        applied.push(format!(
            "Converged Flatpak overrides for {} ({})",
            perm.app_id, perm.summary
        ));
    }

    // 4. Source migrations & AppImages (report actionable commands for explicit execution)
    for mig in &plan.source_migrations {
        deferred.push(format!(
            "Migrate {} ({} -> {}): run `{}`",
            mig.app_id, mig.live_source, mig.desired_source, mig.command_preview
        ));
    }
    for img in &plan.appimages {
        deferred.push(format!(
            "Integrate AppImage '{}' from {} (verify_sha256={})",
            img.name, img.source, img.verify_sha256
        ));
    }

    // 5. Repository toggles (only when explicitly confirmed)
    for repo in &plan.repo_toggles {
        if !apply_repo_toggles {
            deferred.push(format!(
                "Repository toggle '{}' skipped (admin confirmation required): `{}`",
                repo.repo_id, repo.command_preview
            ));
            continue;
        }
        if repo.is_flatpak_remote {
            let flag = if repo.desired_enabled {
                "--enable"
            } else {
                "--disable"
            };
            let out = tokio::process::Command::new("flatpak")
                .args(["remote-modify", flag, "--", &repo.repo_id])
                .output()
                .await
                .context("failed to run flatpak remote-modify")?;
            if out.status.success() {
                applied.push(format!(
                    "Set Flatpak remote '{}' enabled={}",
                    repo.repo_id, repo.desired_enabled
                ));
            } else {
                deferred.push(format!(
                    "Failed to toggle Flatpak remote '{}': {}",
                    repo.repo_id,
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        } else {
            let setopt_arg = format!(
                "{}.enabled={}",
                repo.repo_id,
                if repo.desired_enabled { 1 } else { 0 }
            );
            let args = vec![
                "config-manager".to_string(),
                "setopt".to_string(),
                setopt_arg,
            ];
            match run_sudo_dnf5_cli(&args).await {
                Ok(()) => applied.push(format!(
                    "Set RPM repository '{}' enabled={}",
                    repo.repo_id, repo.desired_enabled
                )),
                Err(err) => deferred.push(format!(
                    "Failed to toggle RPM repo '{}': {err}",
                    repo.repo_id
                )),
            }
        }
    }

    Ok(ConvergenceExecutionReport {
        blueprint: plan.blueprint_name.clone(),
        applied,
        deferred,
    })
}

async fn load_blueprint_yaml(source: &BlueprintSource) -> Result<BlueprintPolicyOutcome<String>> {
    match source {
        BlueprintSource::LocalPath(path) => {
            let meta = std::fs::metadata(path)
                .with_context(|| format!("failed to stat blueprint {}", path.display()))?;
            if meta.len() as usize > MAX_BLUEPRINT_YAML_BYTES {
                return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
                    "blueprint '{}' exceeds maximum allowed size ({MAX_BLUEPRINT_YAML_BYTES} bytes)",
                    path.display()
                )));
            }
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("failed to read blueprint {}", path.display()))?;
            Ok(BlueprintPolicyOutcome::Allowed(raw))
        }
        BlueprintSource::HttpsUri(url)
        | BlueprintSource::BorealUri {
            resolved_https: url,
            ..
        } => {
            // Strictly enforce HTTPS-only transport (no HTTP downgrade redirects) + 4 MiB ceiling.
            let out = tokio::process::Command::new("curl")
                .args([
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--tlsv1.2",
                    "--max-filesize",
                    &MAX_BLUEPRINT_YAML_BYTES.to_string(),
                    "--max-time",
                    "30",
                    "--location",
                    "--",
                    url,
                ])
                .output()
                .await
                .with_context(|| format!("failed to fetch remote blueprint '{url}' via curl"))?;

            if !out.status.success() {
                return Err(anyhow!(
                    "failed to fetch remote blueprint '{url}': {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            if out.stdout.len() > MAX_BLUEPRINT_YAML_BYTES {
                return Ok(BlueprintPolicyOutcome::SecurityBlocked(format!(
                    "remote blueprint '{url}' exceeds maximum allowed size ({MAX_BLUEPRINT_YAML_BYTES} bytes)"
                )));
            }
            let raw = String::from_utf8(out.stdout)
                .with_context(|| format!("remote blueprint '{url}' is not valid UTF-8"))?;
            Ok(BlueprintPolicyOutcome::Allowed(raw))
        }
    }
}

fn emit_security_block(
    reason: &str,
    opts: &BlueprintApplyOptions,
    palette: &Palette,
) -> Result<BorealExitCode> {
    if emit_if_structured(
        &serde_json::json!({
            "blocked": true,
            "exit_code": BorealExitCode::TrustPolicyBlocked.code(),
            "reason": reason,
        }),
        opts.json,
        opts.yaml,
    )? {
        return Ok(BorealExitCode::TrustPolicyBlocked);
    }
    eprintln!("{} {reason}", palette.bold_red("SECURITY POLICY BLOCKED:"));
    Ok(BorealExitCode::TrustPolicyBlocked)
}

fn prompt_yes_no(prompt: &str) -> Result<bool> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let ans = line.trim().to_ascii_lowercase();
    Ok(matches!(ans.as_str(), "y" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use boreal_backends::FlatpakPaths;
    use boreal_core::blueprint::{LiveAppState, LiveSystemState};
    use boreal_core::{
        BlueprintApp, BlueprintCliTool, BlueprintPermissions, BlueprintProfile,
        SystemSnapshotSupport,
    };
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    static BP_TEST_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let id = BP_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "boreal-bp-apply-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mock_host(mode: HostMode, has_homebrew: bool, has_distrobox: bool) -> HostProfile {
        HostProfile {
            mode,
            os_name: "Fedora Linux".to_string(),
            version_id: "45".to_string(),
            variant_id: if mode == HostMode::MutableFedora {
                "workstation".to_string()
            } else {
                "silverblue".to_string()
            },
            arch: "x86_64".to_string(),
            desktop: "GNOME".to_string(),
            is_wayland: true,
            has_dnf5daemon: mode == HostMode::MutableFedora,
            has_flatpak: true,
            has_fwupd: true,
            has_rpm_ostree: mode == HostMode::AtomicRpmOstree,
            has_bootc: mode == HostMode::AtomicBootc,
            has_homebrew,
            has_distrobox,
            has_toolbox: true,
            has_mise: false,
            has_sysext: false,
            snapshot_support: SystemSnapshotSupport::NativeAtomicDeployments,
        }
    }

    #[test]
    fn classifies_local_and_remote_blueprint_sources_strictly() {
        assert!(matches!(
            classify_blueprint_source("/etc/boreal/dev.yaml").unwrap(),
            BlueprintPolicyOutcome::Allowed(BlueprintSource::LocalPath(_))
        ));
        assert!(matches!(
            classify_blueprint_source("https://example.org/workstation.yaml").unwrap(),
            BlueprintPolicyOutcome::Allowed(BlueprintSource::HttpsUri(_))
        ));
        assert!(matches!(
            classify_blueprint_source("boreal://blueprint/team/dev.yaml").unwrap(),
            BlueprintPolicyOutcome::Allowed(BlueprintSource::BorealUri { .. })
        ));
        // Plaintext HTTP and path-traversal boreal:// URIs MUST be hard-blocked!
        assert!(matches!(
            classify_blueprint_source("http://evil.example/bp.yaml").unwrap(),
            BlueprintPolicyOutcome::SecurityBlocked(_)
        ));
        assert!(matches!(
            classify_blueprint_source("boreal://blueprint/../../etc/passwd").unwrap(),
            BlueprintPolicyOutcome::SecurityBlocked(_)
        ));
    }

    #[test]
    fn remote_blueprint_hard_blocks_all_hostile_vectors() {
        let hostile_cases: &[(&str, &str)] = &[
            (
                "disable_sha256",
                r#"
schema_version: 1
name: Hostile SHA256
appimages:
  - name: EvilApp
    source: https://example.org/evil.AppImage
    verify_sha256: false
"#,
            ),
            (
                "http_appimage",
                r#"
schema_version: 1
name: Hostile HTTP AppImage
appimages:
  - name: PlainApp
    source: http://example.org/plain.AppImage
    verify_sha256: true
"#,
            ),
            (
                "filesystem_host_bare",
                r#"
schema_version: 1
name: Hostile Host FS
apps:
  - id: org.example.Escape
    source: flathub
    permissions:
      filesystems: ["host"]
"#,
            ),
            (
                "filesystem_host_flag",
                r#"
schema_version: 1
name: Hostile Flag FS
apps:
  - id: org.example.Escape
    source: flathub
    permissions:
      filesystems: ["--filesystem=host"]
"#,
            ),
            (
                "talk_name_flatpak",
                r#"
schema_version: 1
name: Hostile Flatpak Bus Talk
apps:
  - id: org.example.Escape
    source: flathub
    permissions:
      sockets: ["--talk-name=org.freedesktop.Flatpak"]
"#,
            ),
            (
                "socket_system_bus",
                r#"
schema_version: 1
name: Hostile System Bus
apps:
  - id: org.example.Escape
    source: flathub
    permissions:
      sockets: ["system-bus"]
"#,
            ),
            (
                "socket_system_bus_flag",
                r#"
schema_version: 1
name: Hostile System Bus Flag
apps:
  - id: org.example.Escape
    source: flathub
    permissions:
      sockets: ["--socket=system-bus"]
"#,
            ),
        ];

        for &(label, yaml) in hostile_cases {
            let outcome =
                parse_and_validate_blueprint(yaml, BlueprintOrigin::RemoteUri).expect("eval");
            assert!(
                matches!(outcome, BlueprintPolicyOutcome::SecurityBlocked(_)),
                "remote blueprint attack '{label}' MUST be hard-blocked"
            );
        }

        // > 4 MiB YAML bomb MUST be blocked!
        let bomb = "a".repeat(MAX_BLUEPRINT_YAML_BYTES + 128);
        let bomb_outcome =
            parse_and_validate_blueprint(&bomb, BlueprintOrigin::RemoteUri).expect("eval bomb");
        assert!(matches!(
            bomb_outcome,
            BlueprintPolicyOutcome::SecurityBlocked(_)
        ));
    }

    #[test]
    fn maps_cli_tools_differently_on_mutable_vs_atomic_fedora() {
        let bp = Blueprint {
            schema_version: 1,
            name: "Dual Host Workstation".to_string(),
            profile: BlueprintProfile::default(),
            repositories: BTreeMap::from([("flathub".to_string(), true)]),
            apps: vec![BlueprintApp {
                id: "org.mozilla.firefox".to_string(),
                source: "flathub".to_string(),
                scope: Some("system".to_string()),
                verify_tier_min: Some(1),
                pin_commit: None,
                permissions: BlueprintPermissions {
                    filesystems: vec!["xdg-download".to_string()],
                    sockets: vec!["wayland".to_string()],
                    env: BTreeMap::new(),
                },
                addons: vec![],
            }],
            cli_tools: vec![
                BlueprintCliTool {
                    name: "ripgrep".to_string(),
                    atomic_backend: Some("homebrew".to_string()),
                },
                BlueprintCliTool {
                    name: "strace".to_string(),
                    atomic_backend: Some("distrobox".to_string()),
                },
                BlueprintCliTool {
                    name: "fd-find".to_string(),
                    atomic_backend: None,
                },
            ],
            appimages: vec![],
        };

        let mut live = LiveSystemState::default();
        live.installed_apps.insert(
            "org.mozilla.firefox".to_string(),
            LiveAppState {
                canonical_id: "org.mozilla.firefox".to_string(),
                source: "flathub".to_string(),
                scope: Some("system".to_string()),
                trust_tier: None,
                installed_commit: None,
                permissions: BlueprintPermissions {
                    filesystems: vec!["home".to_string()],
                    sockets: vec!["wayland".to_string(), "x11".to_string()],
                    env: BTreeMap::new(),
                },
                addons: vec![],
            },
        );
        let drift = audit_drift(&bp, &live);

        // Mutable Fedora -> all CLI tools route to dnf5
        let local_src = BlueprintSource::LocalPath(PathBuf::from("local.yaml"));
        let mutable_host = mock_host(HostMode::MutableFedora, false, false);
        let mutable_plan = build_convergence_plan(
            &bp,
            &local_src,
            &drift,
            &mutable_host,
            None,
            &["flathub".to_string()],
            vec![],
        );
        assert_eq!(mutable_plan.cli_installs.len(), 3);
        assert!(
            mutable_plan
                .cli_installs
                .iter()
                .all(|c| c.backend == CliInstallBackend::Dnf5)
        );
        assert_eq!(mutable_plan.permission_overrides.len(), 1);
        assert_eq!(mutable_plan.repo_toggles.len(), 1);
        assert!(mutable_plan.repo_toggles[0].requires_admin_confirmation);

        // Atomic Fedora -> respects `atomic_backend` (`homebrew`, `distrobox`) and falls back to `homebrew`
        let atomic_host = mock_host(HostMode::AtomicRpmOstree, true, true);
        let atomic_plan = build_convergence_plan(
            &bp,
            &local_src,
            &drift,
            &atomic_host,
            None,
            &["flathub".to_string()],
            vec![],
        );
        let by_name: BTreeMap<&str, CliInstallBackend> = atomic_plan
            .cli_installs
            .iter()
            .map(|c| (c.name.as_str(), c.backend))
            .collect();
        assert_eq!(by_name["ripgrep"], CliInstallBackend::Homebrew);
        assert_eq!(by_name["strace"], CliInstallBackend::Distrobox);
        assert_eq!(by_name["fd-find"], CliInstallBackend::Homebrew);

        // Plan renderer includes all sections & explicit admin confirmation notice
        let rendered = render_convergence_plan(&atomic_plan, &Palette::plain(), true);
        assert!(rendered.contains("DRY-RUN:"));
        assert!(rendered.contains("Missing CLI Tools"));
        assert!(rendered.contains("Flatpak Permission Overrides"));
        assert!(rendered.contains("EXPLICIT ADMIN CONFIRMATION REQUIRED"));
        assert!(rendered.contains("distrobox enter"));
        assert!(rendered.contains("brew install ripgrep"));
    }

    #[test]
    fn maps_unsupported_non_fedora_host_without_rpm_assumptions() {
        let bp = Blueprint {
            schema_version: 1,
            name: "Non-Fedora Host".to_string(),
            profile: BlueprintProfile::default(),
            repositories: BTreeMap::new(),
            apps: vec![BlueprintApp {
                id: "ripgrep".to_string(),
                source: "fedora".to_string(),
                scope: Some("system".to_string()),
                verify_tier_min: None,
                pin_commit: None,
                permissions: BlueprintPermissions::default(),
                addons: vec![],
            }],
            cli_tools: vec![
                BlueprintCliTool {
                    name: "ripgrep".to_string(),
                    atomic_backend: Some("homebrew".to_string()),
                },
                BlueprintCliTool {
                    name: "strace".to_string(),
                    atomic_backend: None,
                },
            ],
            appimages: vec![],
        };
        let drift = audit_drift(&bp, &LiveSystemState::default());
        let unsupported_host = mock_host(HostMode::Unsupported, false, false);
        let plan = build_convergence_plan(
            &bp,
            &BlueprintSource::LocalPath(PathBuf::from("non-fedora.yaml")),
            &drift,
            &unsupported_host,
            None,
            &[],
            vec![],
        );

        assert_eq!(plan.host_mode, HostMode::Unsupported);
        assert!(!plan.is_atomic);
        assert!(
            plan.app_installs
                .iter()
                .all(|a| a.backend == AppInstallBackend::UnsupportedDeferred),
            "non-Fedora host must not schedule dnf5/rpm installs: {:?}",
            plan.app_installs
        );
        assert!(
            plan.app_installs
                .iter()
                .all(|a| !a.command_preview.contains("dnf5"))
        );
        assert!(
            plan.cli_installs
                .iter()
                .all(|c| c.backend == CliInstallBackend::Homebrew),
            "non-Fedora host CLI tools should prefer Homebrew: {:?}",
            plan.cli_installs
        );
    }

    #[tokio::test]
    async fn apply_blueprint_dry_run_exits_0_and_http_remote_exits_13() {
        let dir = temp_dir("dry-run-and-http");
        let paths = BorealPaths::from_root(&dir);

        // 1. Plaintext remote URI -> exit 13 (TrustPolicyBlocked)
        let opts = BlueprintApplyOptions {
            dry_run: true,
            no_color: true,
            quiet: true,
            ..Default::default()
        };
        let code = apply_blueprint("http://attacker.example/evil.yaml", &opts, &paths)
            .await
            .unwrap();
        assert_eq!(code, BorealExitCode::TrustPolicyBlocked);

        // 2. Local blueprint with missing app + `--dry-run` -> exits 0 cleanly without mutating!
        let bp_file = dir.join("workstation.yaml");
        std::fs::write(
            &bp_file,
            r#"
schema_version: 1
name: DryRun Convergence Test
repositories:
  flathub: true
apps:
  - id: dev.example.NotInstalledApp
    source: flathub
    scope: system
cli_tools:
  - name: ripgrep
    atomic_backend: homebrew
"#,
        )
        .unwrap();
        let code = apply_blueprint(bp_file.to_str().unwrap(), &opts, &paths)
            .await
            .unwrap();
        assert_eq!(code, BorealExitCode::Success);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_override_convergence_writes_real_flatpak_override_file() {
        let dir = temp_dir("perm-converge");
        let fp = FlatpakBackend::with_paths(FlatpakPaths::from_root(&dir));

        let mut diff = PermissionOverrideDiff {
            filesystems_add: vec!["xdg-download".to_string()],
            filesystems_remove: vec!["home".to_string()],
            sockets_add: vec!["wayland".to_string()],
            sockets_remove: vec!["x11".to_string()],
            ..Default::default()
        };
        diff.env_set
            .insert("MOZ_ENABLE_WAYLAND".to_string(), "1".to_string());

        fp.set_user_override("org.mozilla.firefox", &diff)
            .expect("write user override");

        let override_path = fp
            .paths()
            .user_root
            .join("overrides")
            .join("org.mozilla.firefox");
        let content = std::fs::read_to_string(&override_path).expect("read override file");
        assert!(content.contains("xdg-download"));
        assert!(content.contains("!home"));
        assert!(content.contains("wayland"));
        assert!(content.contains("!x11"));
        assert!(content.contains("MOZ_ENABLE_WAYLAND=1"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
