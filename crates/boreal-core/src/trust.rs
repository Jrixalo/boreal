// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Honest 4-Pillar Trust, Provenance, Confinement & Hardware-Fit Engine.
//!
//! Implements the reconciled Fedora 45 verification rules from Master Plan Part 8:
//! 1. **Provenance & Build Integrity (5 Tiers)**:
//!    - Tier 1 = Fedora Official Koji-signed OR Flathub Verified FOSS (`verified == true`,
//!      OSI/FSF SPDX license via `spdx`, no `proprietary` tag / closed `extra-data`, and
//!      public build log or manifest — placing Firefox in Tier 1 and Obsidian/Discord in Tier 2).
//! 2. **Confinement (Anti-Paradox Law)**:
//!    `StrictSandbox > ScopedSandboxTight > ScopedSandboxBroad > EscapeCapableSandbox >= UnsandboxedHost`.
//!    An unsandboxed host RPM/Homebrew/AppImage can never outrank a sandboxed Flatpak.
//! 3. **Anti-Features & Health**:
//!    Machine-detected Category A flags (`EOL_RUNTIME`, `KNOWN_CVE`, `PROPRIETARY_LICENSE`,
//!    `STALE_UPSTREAM`, `OPAQUE_BINARY`) plus evidence-cited Category B overlays.
//! 4. **Wayland / Desktop Hardware Fit**.

use crate::model::{
    AntiFeature, AppKind, ConfinementTier, PermissionEntry, SourceKind, TrustAssessment, TrustTier,
    WaylandFit,
};

/// Official Fedora repository & OCI remote identifiers eligible for Tier 1 Fedora Official trust.
const FEDORA_OFFICIAL_RPM_ORIGINS: &[&str] = &[
    "fedora",
    "updates",
    "updates-testing",
    "fedora-cisco-openh264",
    "fedora-modular",
    "updates-modular",
    "@fedora",
    "@updates",
    "fedora-updates",
];

const FEDORA_OFFICIAL_FLATPAK_ORIGINS: &[&str] = &["fedora", "fedora-testing"];

/// Return true when `origin` is an official Fedora RPM repository identifier.
pub fn is_fedora_official_rpm_origin(origin: &str) -> bool {
    let origin_lc = origin.trim().to_ascii_lowercase();
    !origin_lc.is_empty() && FEDORA_OFFICIAL_RPM_ORIGINS.iter().any(|&o| o == origin_lc)
}

/// Machine-verified inputs for Pillar 1 Provenance classification.
#[derive(Debug, Clone, Default)]
pub struct ProvenanceInput<'a> {
    pub source_kind: Option<SourceKind>,
    pub origin: &'a str,
    pub license_spdx: Option<&'a str>,
    pub is_gpg_signed: bool,
    pub signed_by_fedora_key: bool,
    pub flathub_verified: bool,
    pub flathub_verify_method: Option<&'a str>,
    pub flathub_verify_detail: Option<&'a str>,
    pub has_build_log_url: bool,
    pub has_public_manifest: bool,
    pub flathub_direct_upload: bool,
    pub has_proprietary_tag: bool,
    pub has_closed_extra_data: bool,
    pub is_fedora_third_party_vendor: bool,
    pub has_cosign_or_gh_attestation: bool,
    pub is_community_gpg_repo: bool,
}

/// Machine-detectable inputs for Pillar 3 Anti-Feature assessment.
#[derive(Debug, Clone, Default)]
pub struct AntiFeatureInput<'a> {
    pub source_kind: Option<SourceKind>,
    pub license_spdx: Option<&'a str>,
    pub flatpak_eol: Option<&'a str>,
    pub has_security_update: bool,
    pub cve_ids: &'a [String],
    pub stale_months: Option<u32>,
    pub has_proprietary_tag: bool,
    pub has_closed_extra_data: bool,
    pub flathub_direct_upload: bool,
    pub has_public_manifest: bool,
    pub has_build_log_url: bool,
    pub overlay_anti_features: &'a [AntiFeature],
}

/// Inputs for Pillar 4 Wayland & display fit classification.
#[derive(Debug, Clone, Default)]
pub struct WaylandFitInput<'a> {
    pub app_kind: Option<AppKind>,
    pub static_perms: &'a [PermissionEntry],
    pub is_electron: bool,
    pub has_ozone_wayland_env: bool,
    pub toolkit_hint: Option<&'a str>,
}

/// Complete input bundle for [`assess_trust`].
#[derive(Debug, Clone)]
pub struct TrustInput<'a> {
    pub source_kind: SourceKind,
    pub app_kind: AppKind,
    pub provenance: ProvenanceInput<'a>,
    pub static_perms: &'a [PermissionEntry],
    pub portals: &'a [PermissionEntry],
    pub anti_features: AntiFeatureInput<'a>,
    pub wayland: WaylandFitInput<'a>,
    pub has_root_install_scripts: bool,
}

/// Evaluate whether an SPDX license expression permits FOSS (OSI-approved or FSF Free/Libre) use.
///
/// Uses `spdx::Expression` boolean evaluation so:
/// - `MIT OR LicenseRef-proprietary` => `true` (FOSS branch satisfies the expression)
/// - `MIT AND LicenseRef-proprietary` => `false` (proprietary requirement fails)
/// - `LicenseRef-proprietary` / `LicenseRef-proprietary=https://...` => `false`
/// - `MPL-2.0`, `GPL-3.0-or-later`, `Apache-2.0`, `CC0-1.0` => `true`
/// - Invalid or empty strings fail closed (`false`).
pub fn is_foss_spdx(expr: &str) -> bool {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return false;
    }

    let parsed = spdx::Expression::parse(trimmed)
        .or_else(|_| spdx::Expression::parse_mode(trimmed, spdx::ParseMode::LAX));

    let Ok(expression) = parsed else {
        return false;
    };

    expression.evaluate(|req| match &req.license {
        spdx::LicenseItem::Spdx { id, .. } => id.is_osi_approved() || id.is_fsf_free_libre(),
        spdx::LicenseItem::Other { .. } => false,
    })
}

/// Classify Pillar 1: Provenance & Build Integrity Tier (1 = highest, 5 = unverified).
///
/// Reconciles live Fedora 45 Flathub telemetry where Firefox (`MPL-2.0`, `direct_upload=true`,
/// open manifest & CI build log) belongs in Tier 1 while verified proprietary apps such as
/// Obsidian and Discord (`LicenseRef-proprietary` / `proprietary` tag) belong in Tier 2.
pub fn classify_provenance(input: &ProvenanceInput<'_>) -> (TrustTier, String) {
    let source_kind = input.source_kind.unwrap_or(SourceKind::Rpm);
    let origin_lc = input.origin.trim().to_ascii_lowercase();
    let foss = input.license_spdx.map(is_foss_spdx).unwrap_or(false);

    // Boreal-curated CLI overlay metadata has no verified Fedora or host package provenance.
    if source_kind == SourceKind::Rpm && origin_lc == "cli-overlay" {
        return (
            TrustTier::Tier5UnverifiedLocal,
            "Boreal-curated CLI metadata; no verified Fedora or host package provenance"
                .to_string(),
        );
    }

    // Tier 1A: Fedora Official Koji-signed packages or Fedora OCI Flatpaks.
    match source_kind {
        SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => {
            if input.signed_by_fedora_key && is_fedora_official_rpm_origin(&origin_lc) {
                return (
                    TrustTier::Tier1OfficialOrVerifiedFoss,
                    format!(
                        "Official Fedora Koji build from '{}' signed with Fedora release GPG key",
                        input.origin
                    ),
                );
            }
        }
        SourceKind::Flatpak
            if FEDORA_OFFICIAL_FLATPAK_ORIGINS
                .iter()
                .any(|&o| o == origin_lc)
                && !input.has_proprietary_tag
                && !input.has_closed_extra_data =>
        {
            return (
                TrustTier::Tier1OfficialOrVerifiedFoss,
                format!(
                    "Official Fedora OCI Flatpak built on Fedora Koji ('{}')",
                    input.origin
                ),
            );
        }
        _ => {}
    }

    // Tier 1B: Flathub Verified FOSS open build (includes Firefox open CI upload!).
    if source_kind == SourceKind::Flatpak && input.flathub_verified {
        let open_build_evidence = input.has_build_log_url || input.has_public_manifest;
        if foss && !input.has_proprietary_tag && !input.has_closed_extra_data && open_build_evidence
        {
            let detail =
                format_verify_detail(input.flathub_verify_method, input.flathub_verify_detail);
            return (
                TrustTier::Tier1OfficialOrVerifiedFoss,
                format!("Flathub Verified FOSS open build{detail}"),
            );
        }

        // Tier 2A: Flathub Verified proprietary / closed binary / opaque direct upload.
        let detail = format_verify_detail(input.flathub_verify_method, input.flathub_verify_detail);
        let reason_tag = if input.has_proprietary_tag || !foss {
            "proprietary license"
        } else if input.has_closed_extra_data {
            "external binary download"
        } else {
            "unverified external build"
        };
        return (
            TrustTier::Tier2VerifiedUpstreamBinary,
            format!("Flathub Verified upstream binary ({reason_tag}){detail}"),
        );
    }

    // Tier 2B: Vendor GPG-signed repo via fedora-third-party.
    if input.is_fedora_third_party_vendor && input.is_gpg_signed {
        return (
            TrustTier::Tier2VerifiedUpstreamBinary,
            format!(
                "Verified upstream vendor GPG-signed repository ('{}')",
                input.origin
            ),
        );
    }

    // Tier 2C: Attested AppImage (Sigstore Cosign / GitHub Artifact Attestation).
    if source_kind == SourceKind::AppImage && input.has_cosign_or_gh_attestation {
        return (
            TrustTier::Tier2VerifiedUpstreamBinary,
            "Upstream AppImage verified via cryptographic attestation".to_string(),
        );
    }

    // Tier 3: Community packaged open recipes (unverified Flathub, Homebrew Core, community GPG repo, Distrobox).
    if source_kind == SourceKind::Flatpak && (origin_lc == "flathub" || input.has_public_manifest) {
        return (
            TrustTier::Tier3CommunityPackaged,
            format!(
                "Community-packaged Flatpak with public manifest ('{}', publisher unverified)",
                input.origin
            ),
        );
    }
    if source_kind == SourceKind::Homebrew {
        return (
            TrustTier::Tier3CommunityPackaged,
            "Community-maintained Homebrew formula with open recipe".to_string(),
        );
    }
    if source_kind == SourceKind::Distrobox {
        return (
            TrustTier::Tier3CommunityPackaged,
            "Containerized Distrobox environment package".to_string(),
        );
    }
    if input.is_community_gpg_repo && input.is_gpg_signed {
        return (
            TrustTier::Tier3CommunityPackaged,
            format!("Community GPG-signed repository ('{}')", input.origin),
        );
    }

    // Tier 4: Unreviewed personal / third-party repositories (COPR, custom .repo).
    if origin_lc.starts_with("copr:")
        || origin_lc.contains("copr")
        || (source_kind == SourceKind::Rpm
            && !origin_lc.is_empty()
            && origin_lc != "local"
            && origin_lc != "@commandline"
            && input.is_gpg_signed)
        || (source_kind == SourceKind::Flatpak && !origin_lc.is_empty() && origin_lc != "local")
    {
        return (
            TrustTier::Tier4UnreviewedThirdParty,
            format!(
                "Unreviewed third-party repository ('{}'); inspect scripts and maintainer trust",
                input.origin
            ),
        );
    }

    // Tier 5: Unsigned / unattested local sideload.
    (
        TrustTier::Tier5UnverifiedLocal,
        match source_kind {
            SourceKind::AppImage => {
                "Unverified AppImage without upstream cryptographic attestation".to_string()
            }
            _ => "Unsigned or unverified local package sideload".to_string(),
        },
    )
}

fn format_verify_detail(method: Option<&str>, detail: Option<&str>) -> String {
    match (method, detail) {
        (Some(m), Some(d)) if !m.is_empty() && !d.is_empty() => format!(" ({m}: {d})"),
        (_, Some(d)) if !d.is_empty() => format!(" ({d})"),
        _ => String::new(),
    }
}

/// Classify Pillar 2: Confinement tier and human-readable static sandbox holes.
///
/// Strictly enforces the **Anti-Paradox Law**:
/// `StrictSandbox > ScopedSandboxTight > ScopedSandboxBroad > EscapeCapableSandbox > UnsandboxedHost`.
pub fn classify_confinement(
    source_kind: SourceKind,
    static_perms: &[PermissionEntry],
    _portals: &[PermissionEntry],
) -> (ConfinementTier, Vec<String>) {
    if source_kind != SourceKind::Flatpak {
        let hole = match source_kind {
            SourceKind::Rpm | SourceKind::RpmOstree | SourceKind::Bootc => {
                "Unsandboxed host RPM (full user filesystem, network & session access)".to_string()
            }
            SourceKind::Homebrew => {
                "Unsandboxed host Homebrew binary (full user access)".to_string()
            }
            SourceKind::Distrobox => {
                "Distrobox container shares $HOME and host session sockets".to_string()
            }
            SourceKind::AppImage => {
                "Unsandboxed host AppImage executable (full user access)".to_string()
            }
            SourceKind::Flatpak => unreachable!(),
        };
        return (ConfinementTier::UnsandboxedHost, vec![hole]);
    }

    if source_kind == SourceKind::Flatpak && static_perms.is_empty() {
        return (ConfinementTier::Unknown, Vec::new());
    }

    let effective = resolve_effective_flatpak_perms(static_perms);

    let mut tier = ConfinementTier::StrictSandbox;
    let mut holes = Vec::new();

    for perm in effective {
        let cat = perm.perm_category.trim().to_ascii_lowercase();
        let target_lc = perm.perm_target.trim().to_ascii_lowercase();
        let mode = perm.access_mode.trim().to_ascii_lowercase();
        let risk_lc = perm.risk_tier.trim().to_ascii_lowercase();

        let (perm_tier, desc) = classify_single_flatpak_perm(&cat, &target_lc, &mode, &risk_lc);
        if perm_tier < tier {
            tier = perm_tier;
        }
        if let Some(d) = desc
            && !holes.contains(&d)
        {
            holes.push(d);
        }
    }

    (tier, holes)
}

/// Resolve layered Flatpak permissions so user `flatpak_override` denials (`access_mode == "deny"`
/// or `!target`) supersede corresponding `static_manifest` allows.
fn resolve_effective_flatpak_perms(perms: &[PermissionEntry]) -> Vec<&PermissionEntry> {
    let mut denied: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();

    for p in perms {
        if p.source == "portal_runtime"
            || p.source == "rpm_unsandboxed"
            || p.perm_category == "portal"
        {
            continue;
        }
        let cat = p.perm_category.trim().to_ascii_lowercase();
        let raw_target = p.perm_target.trim().to_ascii_lowercase();
        let mode = p.access_mode.trim().to_ascii_lowercase();
        if mode == "deny" {
            let base = raw_target
                .strip_prefix('!')
                .unwrap_or(&raw_target)
                .to_string();
            denied.insert((cat, base));
        } else if let Some(neg) = raw_target.strip_prefix('!') {
            denied.insert((cat, neg.to_string()));
        }
    }

    perms
        .iter()
        .filter(|p| {
            if p.source == "portal_runtime"
                || p.source == "rpm_unsandboxed"
                || p.perm_category == "portal"
            {
                return false;
            }
            let mode = p.access_mode.trim().to_ascii_lowercase();
            let raw_target = p.perm_target.trim().to_ascii_lowercase();
            if mode == "deny" || raw_target.starts_with('!') {
                return false;
            }
            let cat = p.perm_category.trim().to_ascii_lowercase();
            let base = raw_target
                .strip_suffix(":rw")
                .or_else(|| raw_target.strip_suffix(":ro"))
                .or_else(|| raw_target.strip_suffix(":create"))
                .unwrap_or(&raw_target)
                .to_string();
            !denied.contains(&(cat.clone(), raw_target)) && !denied.contains(&(cat, base))
        })
        .collect()
}

fn classify_single_flatpak_perm(
    cat: &str,
    target_lc: &str,
    mode: &str,
    risk_lc: &str,
) -> (ConfinementTier, Option<String>) {
    // Explicit escape risk tag always maps to EscapeCapableSandbox.
    if risk_lc == "escape" {
        return (
            ConfinementTier::EscapeCapableSandbox,
            Some(format!("Sandbox-escape capability ({cat}={target_lc})")),
        );
    }

    match cat {
        "filesystem" => {
            let is_ro = target_lc.ends_with(":ro") || mode == "ro" || mode == "read-only";
            let base = target_lc
                .strip_suffix(":rw")
                .or_else(|| target_lc.strip_suffix(":ro"))
                .or_else(|| target_lc.strip_suffix(":create"))
                .unwrap_or(target_lc);

            if matches!(base, "host" | "host-os") && !is_ro {
                (
                    ConfinementTier::EscapeCapableSandbox,
                    Some(format!("Full host filesystem write access ({target_lc})")),
                )
            } else if matches!(base, "host" | "host-os" | "host-etc" | "home") {
                (
                    ConfinementTier::ScopedSandboxBroad,
                    Some(format!("Broad filesystem access ({target_lc})")),
                )
            } else if base.starts_with("xdg-run/pipewire")
                || base.starts_with("xdg-run/gvfsd")
                || risk_lc == "safe"
            {
                (ConfinementTier::StrictSandbox, None)
            } else {
                (
                    ConfinementTier::ScopedSandboxTight,
                    Some(format!("Scoped folder access ({target_lc})")),
                )
            }
        }
        "socket" => match target_lc {
            "session-bus" | "system-bus" => (
                ConfinementTier::EscapeCapableSandbox,
                Some(format!("Unrestricted D-Bus socket ({target_lc})")),
            ),
            "x11" | "ssh-auth" | "gpg-agent" => (
                ConfinementTier::ScopedSandboxBroad,
                Some(format!("Broad host socket ({target_lc})")),
            ),
            "wayland" | "pulseaudio" | "pipewire" => (ConfinementTier::StrictSandbox, None),
            "fallback-x11" => (
                ConfinementTier::ScopedSandboxTight,
                Some("X11 fallback socket (only when Wayland unavailable)".to_string()),
            ),
            _ => (
                ConfinementTier::ScopedSandboxTight,
                Some(format!("Socket access ({target_lc})")),
            ),
        },
        "bus_talk" | "bus_own" => {
            let is_escape_bus = target_lc == "org.freedesktop.flatpak"
                || target_lc.starts_with("org.freedesktop.flatpak.")
                || target_lc == "org.freedesktop.systemd1"
                || target_lc.starts_with("org.freedesktop.systemd1.")
                || target_lc == "org.freedesktop.dbus"
                || target_lc == "*";
            if is_escape_bus {
                (
                    ConfinementTier::EscapeCapableSandbox,
                    Some(format!("Host control D-Bus interface ({target_lc})")),
                )
            } else if target_lc == "org.freedesktop.secrets"
                || target_lc.starts_with("org.gnome.shell")
                || target_lc.starts_with("org.kde.kwin")
            {
                (
                    ConfinementTier::ScopedSandboxBroad,
                    Some(format!("Elevated D-Bus interface ({target_lc})")),
                )
            } else if risk_lc == "safe" {
                (ConfinementTier::StrictSandbox, None)
            } else {
                (
                    ConfinementTier::ScopedSandboxTight,
                    Some(format!("Scoped D-Bus talk ({target_lc})")),
                )
            }
        }
        "device" => match target_lc {
            "dri" => (ConfinementTier::StrictSandbox, None),
            "all" => (
                ConfinementTier::ScopedSandboxBroad,
                Some("All host hardware devices (device=all)".to_string()),
            ),
            _ => (
                ConfinementTier::ScopedSandboxTight,
                Some(format!("Hardware device access ({target_lc})")),
            ),
        },
        "share" => match target_lc {
            "ipc" => (ConfinementTier::StrictSandbox, None),
            "network" => (
                ConfinementTier::ScopedSandboxTight,
                Some("Network access".to_string()),
            ),
            _ => (
                ConfinementTier::ScopedSandboxTight,
                Some(format!("Shared namespace ({target_lc})")),
            ),
        },
        _ => match risk_lc {
            "safe" => (ConfinementTier::StrictSandbox, None),
            "elevated" | "host" => (
                ConfinementTier::ScopedSandboxBroad,
                Some(format!("Elevated static permission ({cat}={target_lc})")),
            ),
            _ => (
                ConfinementTier::ScopedSandboxTight,
                Some(format!("Static permission ({cat}={target_lc})")),
            ),
        },
    }
}

/// Detect Pillar 3 machine-verifiable Category A anti-features and merge evidence-cited Category B flags.
pub fn detect_anti_features(input: &AntiFeatureInput<'_>) -> Vec<AntiFeature> {
    let mut out = Vec::new();

    if let Some(eol) = input.flatpak_eol.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(AntiFeature {
            code: "EOL_RUNTIME".to_string(),
            severity: "high".to_string(),
            evidence_url: None,
            detail: format!("End-of-life runtime or application: {eol}"),
        });
    }

    if input.has_security_update || !input.cve_ids.is_empty() {
        let detail = if input.cve_ids.is_empty() {
            "Unapplied security update available".to_string()
        } else {
            format!("Known vulnerabilities: {}", input.cve_ids.join(", "))
        };
        out.push(AntiFeature {
            code: "KNOWN_CVE".to_string(),
            severity: "high".to_string(),
            evidence_url: None,
            detail,
        });
    }

    let is_proprietary = input.has_proprietary_tag
        || input
            .license_spdx
            .map(|lic| !lic.trim().is_empty() && !is_foss_spdx(lic))
            .unwrap_or(false);
    if is_proprietary {
        out.push(AntiFeature {
            code: "PROPRIETARY_LICENSE".to_string(),
            severity: "warn".to_string(),
            evidence_url: None,
            detail: format!(
                "Non-FOSS / proprietary license ({})",
                input.license_spdx.unwrap_or("proprietary")
            ),
        });
    }

    if let Some(months) = input.stale_months
        && months > 36
    {
        out.push(AntiFeature {
            code: "STALE_UPSTREAM".to_string(),
            severity: "info".to_string(),
            evidence_url: None,
            detail: format!("No upstream release recorded for {months} months"),
        });
    }

    let is_opaque = input.has_closed_extra_data
        || (input.source_kind == Some(SourceKind::Flatpak)
            && input.flathub_direct_upload
            && !input.has_public_manifest
            && !input.has_build_log_url);
    if is_opaque {
        out.push(AntiFeature {
            code: "OPAQUE_BINARY".to_string(),
            severity: "warn".to_string(),
            evidence_url: None,
            detail: "Distributes opaque external binary without open reproducible build log"
                .to_string(),
        });
    }

    // Category B overlay anti-features require a public evidence URL (anti-slander invariant).
    for af in input.overlay_anti_features {
        if af
            .evidence_url
            .as_deref()
            .map(|u| u.starts_with("https://"))
            .unwrap_or(false)
            && !out.iter().any(|existing| existing.code == af.code)
        {
            out.push(af.clone());
        }
    }

    out
}

/// Classify Pillar 4: Wayland & desktop display fit.
pub fn classify_wayland_fit(input: &WaylandFitInput<'_>) -> WaylandFit {
    if let Some(kind) = input.app_kind
        && matches!(
            kind,
            AppKind::Console
                | AppKind::CliCurated
                | AppKind::CliTool
                | AppKind::Runtime
                | AppKind::Library
        )
    {
        return WaylandFit::TerminalOrHeadless;
    }

    let mut has_wayland = false;
    let mut has_x11 = false;

    for perm in resolve_effective_flatpak_perms(input.static_perms) {
        if !perm.perm_category.eq_ignore_ascii_case("socket") {
            continue;
        }
        let target = perm.perm_target.trim().to_ascii_lowercase();
        if target == "wayland" {
            has_wayland = true;
        } else if target == "x11" || target == "fallback-x11" {
            has_x11 = true;
        }
    }

    if has_wayland {
        if input.is_electron && !input.has_ozone_wayland_env {
            return WaylandFit::WaylandReadyNeedsToggle;
        }
        return WaylandFit::WaylandNative;
    }

    if has_x11 {
        if input.is_electron {
            return WaylandFit::WaylandReadyNeedsToggle;
        }
        return WaylandFit::XWaylandLegacy;
    }

    if let Some(toolkit) = input.toolkit_hint {
        let tk = toolkit.to_ascii_lowercase();
        if tk.contains("gtk4")
            || tk.contains("libadwaita")
            || tk.contains("qt6")
            || tk.contains("wayland")
            || tk.contains("gtk3")
            || tk.contains("qt5")
        {
            return WaylandFit::WaylandNative;
        }
        if tk.contains("electron") {
            return if input.has_ozone_wayland_env {
                WaylandFit::WaylandNative
            } else {
                WaylandFit::WaylandReadyNeedsToggle
            };
        }
        if tk.contains("x11") || tk.contains("xwayland") || tk.contains("wine") {
            return WaylandFit::XWaylandLegacy;
        }
    }

    WaylandFit::Unknown
}

/// Run the full 4-Pillar Trust & Fit engine and produce a [`TrustAssessment`].
pub fn assess_trust(input: &TrustInput<'_>) -> TrustAssessment {
    let mut prov_in = input.provenance.clone();
    if prov_in.source_kind.is_none() {
        prov_in.source_kind = Some(input.source_kind);
    }
    let (provenance, provenance_reason) = classify_provenance(&prov_in);
    let (confinement, confinement_holes) =
        classify_confinement(input.source_kind, input.static_perms, input.portals);

    let mut af_in = input.anti_features.clone();
    if af_in.source_kind.is_none() {
        af_in.source_kind = Some(input.source_kind);
    }
    let anti_features = detect_anti_features(&af_in);

    let mut wl_in = input.wayland.clone();
    if wl_in.app_kind.is_none() {
        wl_in.app_kind = Some(input.app_kind);
    }
    if wl_in.static_perms.is_empty() {
        wl_in.static_perms = input.static_perms;
    }
    let wayland_fit = classify_wayland_fit(&wl_in);

    let is_foss =
        !prov_in.has_proprietary_tag && prov_in.license_spdx.map(is_foss_spdx).unwrap_or(false);

    let portals = input
        .portals
        .iter()
        .map(|p| p.perm_target.clone())
        .collect();

    TrustAssessment {
        provenance,
        provenance_reason,
        confinement,
        confinement_holes,
        portals,
        anti_features,
        wayland_fit,
        is_foss,
        has_root_install_scripts: input.has_root_install_scripts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perm(cat: &str, target: &str, risk: &str) -> PermissionEntry {
        PermissionEntry {
            perm_category: cat.to_string(),
            perm_target: target.to_string(),
            access_mode: "allow".to_string(),
            risk_tier: risk.to_string(),
            is_overridden: false,
            source: "static_manifest".to_string(),
        }
    }

    #[test]
    fn spdx_foss_validation_rejects_proprietary() {
        assert!(is_foss_spdx("MPL-2.0"));
        assert!(is_foss_spdx("GPL-3.0-or-later"));
        assert!(is_foss_spdx("MIT AND Apache-2.0"));
        assert!(is_foss_spdx("MIT OR LicenseRef-proprietary"));
        assert!(is_foss_spdx("CC0-1.0"));
        assert!(is_foss_spdx("GPL-2.0-only WITH Classpath-exception-2.0"));

        assert!(!is_foss_spdx("LicenseRef-proprietary"));
        assert!(!is_foss_spdx(
            "LicenseRef-proprietary=https://obsidian.md/license"
        ));
        assert!(!is_foss_spdx("MIT AND LicenseRef-proprietary"));
        assert!(!is_foss_spdx(""));
        assert!(!is_foss_spdx("NotAValidLicense123"));
    }

    #[test]
    fn provenance_puts_firefox_tier1_and_obsidian_discord_tier2() {
        // Firefox on live F45 Flathub: verified=true, MPL-2.0, direct_upload=true, build_log + manifest
        let firefox = ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: "flathub",
            license_spdx: Some("MPL-2.0"),
            flathub_verified: true,
            flathub_verify_method: Some("website"),
            flathub_verify_detail: Some("mozilla.org"),
            has_build_log_url: true,
            has_public_manifest: true,
            flathub_direct_upload: true,
            has_proprietary_tag: false,
            ..Default::default()
        };
        let (tier, reason) = classify_provenance(&firefox);
        assert_eq!(tier, TrustTier::Tier1OfficialOrVerifiedFoss);
        assert!(reason.contains("mozilla.org"));

        // Obsidian on live F45 Flathub: verified=true, build_log_url present, proprietary license
        let obsidian = ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: "flathub",
            license_spdx: Some("LicenseRef-proprietary=https://obsidian.md/license"),
            flathub_verified: true,
            flathub_verify_method: Some("website"),
            flathub_verify_detail: Some("obsidian.md"),
            has_build_log_url: true,
            has_public_manifest: true,
            flathub_direct_upload: false,
            has_proprietary_tag: true,
            ..Default::default()
        };
        let (tier, _) = classify_provenance(&obsidian);
        assert_eq!(tier, TrustTier::Tier2VerifiedUpstreamBinary);

        // Discord: verified + closed extra-data binary
        let discord = ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: "flathub",
            license_spdx: Some("LicenseRef-proprietary"),
            flathub_verified: true,
            has_build_log_url: true,
            has_closed_extra_data: true,
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&discord).0,
            TrustTier::Tier2VerifiedUpstreamBinary
        );

        // Official Fedora RPM
        let fedora_rpm = ProvenanceInput {
            source_kind: Some(SourceKind::Rpm),
            origin: "updates",
            license_spdx: Some("GPL-3.0-or-later"),
            is_gpg_signed: true,
            signed_by_fedora_key: true,
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&fedora_rpm).0,
            TrustTier::Tier1OfficialOrVerifiedFoss
        );

        // Unverified community Flathub (e.g. Blender on F45)
        let blender = ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: "flathub",
            license_spdx: Some("GPL-3.0-or-later"),
            flathub_verified: false,
            has_public_manifest: true,
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&blender).0,
            TrustTier::Tier3CommunityPackaged
        );

        // COPR repo -> Tier 4
        let copr = ProvenanceInput {
            source_kind: Some(SourceKind::Rpm),
            origin: "copr:copr.fedorainfracloud.org:user:pkg",
            is_gpg_signed: true,
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&copr).0,
            TrustTier::Tier4UnreviewedThirdParty
        );

        // Unsigned local sideload -> Tier 5
        let local_appimage = ProvenanceInput {
            source_kind: Some(SourceKind::AppImage),
            origin: "local",
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&local_appimage).0,
            TrustTier::Tier5UnverifiedLocal
        );
    }

    #[test]
    fn anti_paradox_confinement_law_holds_strictly() {
        let strict_perms = vec![
            perm("socket", "wayland", "safe"),
            perm("device", "dri", "safe"),
            perm("socket", "pulseaudio", "safe"),
        ];
        let tight_perms = vec![
            perm("socket", "wayland", "safe"),
            perm("share", "network", "moderate"),
            perm("filesystem", "xdg-videos", "moderate"),
        ];
        let broad_perms = vec![
            perm("socket", "wayland", "safe"),
            perm("filesystem", "home", "elevated"),
        ];
        let escape_perms = vec![
            perm("filesystem", "host", "escape"),
            perm("bus_talk", "org.freedesktop.Flatpak", "escape"),
        ];

        let (c_strict, holes_strict) =
            classify_confinement(SourceKind::Flatpak, &strict_perms, &[]);
        let (c_tight, _) = classify_confinement(SourceKind::Flatpak, &tight_perms, &[]);
        let (c_broad, _) = classify_confinement(SourceKind::Flatpak, &broad_perms, &[]);
        let (c_escape, _) = classify_confinement(SourceKind::Flatpak, &escape_perms, &[]);
        let (c_rpm, _) = classify_confinement(SourceKind::Rpm, &[], &[]);
        let (c_brew, _) = classify_confinement(SourceKind::Homebrew, &[], &[]);
        let (c_unknown, unknown_holes) = classify_confinement(SourceKind::Flatpak, &[], &[]);

        assert_eq!(c_strict, ConfinementTier::StrictSandbox);
        assert!(holes_strict.is_empty());
        assert_eq!(c_tight, ConfinementTier::ScopedSandboxTight);
        assert_eq!(c_broad, ConfinementTier::ScopedSandboxBroad);
        assert_eq!(c_escape, ConfinementTier::EscapeCapableSandbox);
        assert_eq!(c_rpm, ConfinementTier::UnsandboxedHost);
        assert_eq!(c_brew, ConfinementTier::UnsandboxedHost);
        assert_eq!(c_unknown, ConfinementTier::Unknown);
        assert!(unknown_holes.is_empty());
        assert!(c_unknown < c_rpm);

        // Strict Anti-Paradox ordering invariant:
        assert!(c_strict > c_tight);
        assert!(c_tight > c_broad);
        assert!(c_broad > c_escape);
        assert!(c_escape >= c_rpm);
        assert!(c_broad > c_rpm);
    }

    #[test]
    fn detects_anti_features_and_enforces_evidence_url_for_overlays() {
        let overlay = vec![
            AntiFeature {
                code: "TRACKING_TELEMETRY".to_string(),
                severity: "warn".to_string(),
                evidence_url: Some("https://example.org/privacy-audit".to_string()),
                detail: "Sends opt-out telemetry".to_string(),
            },
            AntiFeature {
                code: "UNVERIFIED_GOSSIP".to_string(),
                severity: "warn".to_string(),
                evidence_url: None, // Must be rejected!
                detail: "No citation".to_string(),
            },
        ];
        let cves = vec!["CVE-2026-1234".to_string()];
        let afs = detect_anti_features(&AntiFeatureInput {
            source_kind: Some(SourceKind::Flatpak),
            license_spdx: Some("LicenseRef-proprietary"),
            flatpak_eol: Some("org.freedesktop.Platform 22.08 is EOL"),
            has_security_update: true,
            cve_ids: &cves,
            stale_months: Some(42),
            has_closed_extra_data: true,
            overlay_anti_features: &overlay,
            ..Default::default()
        });

        let codes: Vec<&str> = afs.iter().map(|a| a.code.as_str()).collect();
        assert!(codes.contains(&"EOL_RUNTIME"));
        assert!(codes.contains(&"KNOWN_CVE"));
        assert!(codes.contains(&"PROPRIETARY_LICENSE"));
        assert!(codes.contains(&"STALE_UPSTREAM"));
        assert!(codes.contains(&"OPAQUE_BINARY"));
        assert!(codes.contains(&"TRACKING_TELEMETRY"));
        assert!(!codes.contains(&"UNVERIFIED_GOSSIP"));
    }

    #[test]
    fn classifies_wayland_fit_accurately() {
        let wl_perms = vec![perm("socket", "wayland", "safe")];
        let x11_perms = vec![perm("socket", "x11", "elevated")];

        assert_eq!(
            classify_wayland_fit(&WaylandFitInput {
                app_kind: Some(AppKind::Desktop),
                static_perms: &wl_perms,
                ..Default::default()
            }),
            WaylandFit::WaylandNative
        );
        assert_eq!(
            classify_wayland_fit(&WaylandFitInput {
                app_kind: Some(AppKind::Desktop),
                static_perms: &wl_perms,
                is_electron: true,
                has_ozone_wayland_env: false,
                ..Default::default()
            }),
            WaylandFit::WaylandReadyNeedsToggle
        );
        assert_eq!(
            classify_wayland_fit(&WaylandFitInput {
                app_kind: Some(AppKind::Desktop),
                static_perms: &x11_perms,
                ..Default::default()
            }),
            WaylandFit::XWaylandLegacy
        );
        assert_eq!(
            classify_wayland_fit(&WaylandFitInput {
                app_kind: Some(AppKind::CliCurated),
                ..Default::default()
            }),
            WaylandFit::TerminalOrHeadless
        );
    }

    #[test]
    fn assess_trust_combines_all_four_pillars() {
        let perms = vec![
            perm("socket", "wayland", "safe"),
            perm("share", "network", "moderate"),
        ];
        let portals = vec![PermissionEntry {
            perm_category: "portal".to_string(),
            perm_target: "org.freedesktop.portal.FileChooser".to_string(),
            access_mode: "allow".to_string(),
            risk_tier: "safe".to_string(),
            is_overridden: false,
            source: "portal_runtime".to_string(),
        }];

        let assessment = assess_trust(&TrustInput {
            source_kind: SourceKind::Flatpak,
            app_kind: AppKind::Desktop,
            provenance: ProvenanceInput {
                origin: "flathub",
                license_spdx: Some("MPL-2.0"),
                flathub_verified: true,
                flathub_verify_method: Some("website"),
                flathub_verify_detail: Some("mozilla.org"),
                has_build_log_url: true,
                has_public_manifest: true,
                ..Default::default()
            },
            static_perms: &perms,
            portals: &portals,
            anti_features: AntiFeatureInput {
                license_spdx: Some("MPL-2.0"),
                ..Default::default()
            },
            wayland: WaylandFitInput::default(),
            has_root_install_scripts: false,
        });

        assert_eq!(
            assessment.provenance,
            TrustTier::Tier1OfficialOrVerifiedFoss
        );
        assert_eq!(assessment.confinement, ConfinementTier::ScopedSandboxTight);
        assert_eq!(assessment.wayland_fit, WaylandFit::WaylandNative);
        assert!(assessment.is_foss);
        assert!(assessment.anti_features.is_empty());
        assert_eq!(assessment.portals.len(), 1);
    }

    #[test]
    fn flatpak_overrides_tighten_confinement_and_update_wayland_fit() {
        let perms = vec![
            perm("socket", "wayland", "safe"),
            perm("filesystem", "home", "elevated"),
            PermissionEntry {
                perm_category: "filesystem".to_string(),
                perm_target: "home".to_string(),
                access_mode: "deny".to_string(),
                risk_tier: "safe".to_string(),
                is_overridden: true,
                source: "flatpak_override".to_string(),
            },
        ];
        let (conf, holes) = classify_confinement(SourceKind::Flatpak, &perms, &[]);
        assert_eq!(conf, ConfinementTier::StrictSandbox);
        assert!(holes.is_empty());

        // Direct upload with NO public manifest or build log falls back to Tier 2.
        let opaque_direct = ProvenanceInput {
            source_kind: Some(SourceKind::Flatpak),
            origin: "flathub",
            license_spdx: Some("MPL-2.0"),
            flathub_verified: true,
            flathub_direct_upload: true,
            has_build_log_url: false,
            has_public_manifest: false,
            ..Default::default()
        };
        assert_eq!(
            classify_provenance(&opaque_direct).0,
            TrustTier::Tier2VerifiedUpstreamBinary
        );
    }

    #[test]
    fn cli_overlay_origin_is_never_fedora_verified() {
        assert!(is_fedora_official_rpm_origin("fedora"));
        assert!(is_fedora_official_rpm_origin("updates-testing"));
        assert!(!is_fedora_official_rpm_origin("cli-overlay"));
        assert!(!is_fedora_official_rpm_origin("local"));
        assert!(!is_fedora_official_rpm_origin(""));

        // Even if a caller supplies Fedora-signing flags, curated overlay metadata
        // must remain Tier 5 with an honest curated-metadata reason.
        let curated = ProvenanceInput {
            source_kind: Some(SourceKind::Rpm),
            origin: "cli-overlay",
            license_spdx: Some("GPL-3.0-or-later"),
            is_gpg_signed: true,
            signed_by_fedora_key: true,
            has_public_manifest: true,
            ..Default::default()
        };
        let (tier, reason) = classify_provenance(&curated);
        assert_eq!(tier, TrustTier::Tier5UnverifiedLocal);
        assert!(reason.contains("Boreal-curated CLI metadata"));
        assert!(!reason.contains("Fedora Koji"));
        assert!(!reason.contains("signed with Fedora"));
    }
}
