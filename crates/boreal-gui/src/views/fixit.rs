// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Actionable "Fix-It" Recovery Dialogs (`adw::Dialog`) — 100% Fedora-Legal Compliant,
//! styled with Jrixalo Design System v2.0.1 ("Frosted Espresso").
//!
//! Accessible from transaction errors, System Doctor, Updates, and App Detail, covering all
//! 6 reconciled Fedora recovery workflows:
//! 1. Generic DNF5 Package Conflict (`[Preview Safe Swap]` -> generic secondary dry-run Diff)
//! 2. Low `/boot` or `/var` Disk Space (unused Flatpak runtimes / confirmed orphaned `~/.var/app` / old kernels + `[Free Space & Retry]`)
//! 3. Untrusted Repository GPG Key (fail-closed on Esc/X, disabled Trust for Hub preview, full fingerprint, UID, URL, timestamp)
//! 4. Fedora Media Codecs & Third-Party Repos (`[Enable Cisco OpenH264]` & `[Configure Fedora Third-Party…]` with live status pill refresh & copyable commands)
//! 5. Blurry Electron App on Scaled Wayland Display (safe `ELECTRON_OZONE_PLATFORM_HINT=auto` + `sockets=wayland;fallback-x11;` + explicit opt-in `[Hardened Wayland-Only (!x11)]`, full scrollable Flatpak picker)
//! 6. Broken/404 COPR Repo After Fedora Upgrade (enabled COPR repos only, copyable fallback command, `[Temporarily Disable Repo & Retry]`).

use crate::state::{AppContext, format_bytes, format_timestamp_short};
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::{
    build_pill, jx_alert, jx_section_overline, plain_action_row, plain_alert_dialog,
    plain_entry_row, plain_pref_group, plain_switch_row, plain_toast, present_jx_dialog, row_icon,
    switch_row_icon,
};
use boreal_backends::{
    Dnf5Backend, FlatpakBackend, GpgKeyImportRequest, OrphanedAppData, PermissionOverrideDiff,
    TxRequest,
};
use boreal_core::{HostMode, InstallScope};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

/// Structured input for each of the 6 reconciled Fedora "Fix-It" recovery workflows.
#[derive(Debug, Clone)]
pub enum FixItScenario {
    /// 1. Generic DNF5 package conflict with dynamic secondary dry-run swap preview.
    DnfConflict {
        targets: Vec<String>,
        summary: String,
        problems: Vec<String>,
    },
    /// 2. Low `/boot` or `/var` disk space with live reclamation and retry.
    LowDiskSpace { mount_point: String, detail: String },
    /// 3. Untrusted repository GPG key verification (fail-closed by default).
    UntrustedGpgKey { request: GpgKeyImportRequest },
    /// 4. Fedora-Legal media codecs (Cisco OpenH264) & official `fedora-third-party` repos.
    MediaCodecsAndThirdParty { context_note: Option<String> },
    /// 5. Blurry Electron app on scaled Wayland display (safe `auto` + optional hardened `!x11`).
    BlurryElectronWayland {
        app_id: String,
        display_name: String,
    },
    /// 6. Broken / HTTP 404 COPR repository after a Fedora release upgrade.
    BrokenCoprRepo {
        repo_ids: Vec<String>,
        error_detail: String,
    },
}

impl FixItScenario {
    pub fn dialog_title(&self) -> &'static str {
        match self {
            Self::DnfConflict { .. } => "Fix-It · Package Conflict Recovery",
            Self::LowDiskSpace { .. } => "Fix-It · Low Disk Space Recovery",
            Self::UntrustedGpgKey { .. } => "Fix-It · Verify Repository GPG Key",
            Self::MediaCodecsAndThirdParty { .. } => "Fix-It · Fedora Media & Third-Party Repos",
            Self::BlurryElectronWayland { .. } => "Fix-It · Blurry Electron App on Wayland",
            Self::BrokenCoprRepo { .. } => "Fix-It · Broken COPR Repository Recovery",
        }
    }
}

/// Returns the live host mode from the cached `HostProfile` when present, falling back to cheap
/// offline detection (`/etc/os-release`, no D-Bus) so the UI never blocks waiting for a probe.
pub fn current_fixit_host_mode(ctx: &AppContext) -> HostMode {
    if let Some(profile) = ctx.host_profile.borrow().as_ref() {
        return profile.mode;
    }
    boreal_backends::host::detect_host_mode_offline()
}

/// Whether a Fix-It recovery workflow applies to the given host mode.
///
/// DNF5 package conflict resolution, Fedora media codecs / third-party repositories, and
/// broken COPR repository recovery are Fedora-only and must never be offered or executed on
/// unsupported (non-Fedora) hosts. Generic Flatpak/Wayland, disk space, and GPG inspection
/// workflows remain available everywhere.
pub fn workflow_available_on_host(mode: HostMode, workflow: &FixItScenario) -> bool {
    match workflow {
        FixItScenario::DnfConflict { .. }
        | FixItScenario::MediaCodecsAndThirdParty { .. }
        | FixItScenario::BrokenCoprRepo { .. } => mode.is_fedora_family(),
        FixItScenario::LowDiskSpace { .. }
        | FixItScenario::UntrustedGpgKey { .. }
        | FixItScenario::BlurryElectronWayland { .. } => true,
    }
}

/// Whether the Fedora media codecs & third-party repositories workflow may be shown/run.
pub fn show_media_codecs_on_host(mode: HostMode) -> bool {
    workflow_available_on_host(
        mode,
        &FixItScenario::MediaCodecsAndThirdParty { context_note: None },
    )
}

/// Short implementation-free reason shown when a Fedora-only workflow is unavailable.
fn fedora_only_unavailable_message(scenario: &FixItScenario) -> &'static str {
    match scenario {
        FixItScenario::DnfConflict { .. } => {
            "DNF5 package conflict recovery requires a Fedora-family host with DNF5 and is not available on this non-Fedora host. Use your distribution's package manager or Flatpak instead."
        }
        FixItScenario::MediaCodecsAndThirdParty { .. } => {
            "Fedora's OpenH264 repository and third-party repository mechanism only apply to Fedora-family hosts, so this workflow is unavailable on this host. Install codecs through your distribution's package manager or Flatpak/Flathub runtime extensions instead."
        }
        FixItScenario::BrokenCoprRepo { .. } => {
            "COPR repository recovery only applies to Fedora-family hosts and is not available on this non-Fedora host. Use your distribution's package manager or Flatpak instead."
        }
        FixItScenario::LowDiskSpace { .. }
        | FixItScenario::UntrustedGpgKey { .. }
        | FixItScenario::BlurryElectronWayland { .. } => {
            "This recovery workflow is not available on this host."
        }
    }
}

/// Renders the informative Fedora-only notice (no copyable/run commands or action buttons)
/// used when a Fedora-specific workflow is invoked on an unsupported host.
fn build_fedora_only_unavailable_ui(
    dialog: &adw::Dialog,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    scenario: &FixItScenario,
) {
    body.append(&jx_section_overline("FEDORA-ONLY RECOVERY WORKFLOW"));
    body.append(&jx_alert(
        "warning",
        "boreal-warning-symbolic",
        "Unavailable on This Host (Fedora-Only)",
        Some(fedora_only_unavailable_message(scenario)),
    ));

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    footer.append(&close_btn);
}

/// Optional callbacks invoked when a user completes a Fix-It action (e.g. Retry or GPG Trust).
#[derive(Default)]
pub struct FixItCallbacks {
    pub on_retry: Option<Rc<dyn Fn()>>,
    pub on_gpg_decision: Option<Rc<dyn Fn(bool)>>,
}

/// Classify a raw transaction/system error string into the best matching Fix-It recovery scenario.
pub fn classify_error_to_fixit(
    error_text: &str,
    target_hint: Option<&str>,
) -> Option<FixItScenario> {
    let lower = error_text.to_ascii_lowercase();

    // 6. Broken/404 COPR repo after Fedora upgrade
    if (lower.contains("copr") || lower.contains("repomd.xml"))
        && (lower.contains("404")
            || lower.contains("cannot download")
            || lower.contains("failed to download metadata")
            || lower.contains("status code: 404")
            || lower.contains("does not have a release"))
    {
        let repo_ids = extract_copr_repo_ids(error_text);
        return Some(FixItScenario::BrokenCoprRepo {
            repo_ids,
            error_detail: error_text.trim().to_string(),
        });
    }

    // 2. Low /boot or /var disk space
    if lower.contains("no space left on device")
        || lower.contains("needs more space")
        || lower.contains("insufficient space")
        || (lower.contains("/boot") && lower.contains("space"))
        || (lower.contains("/var") && lower.contains("space"))
    {
        let mount = if lower.contains("/boot") {
            "/boot".to_string()
        } else {
            "/var".to_string()
        };
        return Some(FixItScenario::LowDiskSpace {
            mount_point: mount,
            detail: error_text.trim().to_string(),
        });
    }

    // 3. Untrusted repository GPG key
    if lower.contains("gpg")
        || lower.contains("public key")
        || lower.contains("nokey")
        || lower.contains("openpgp")
        || lower.contains("repo_key_import")
    {
        return Some(FixItScenario::UntrustedGpgKey {
            request: GpgKeyImportRequest {
                session_path: String::new(),
                key_id: extract_key_hint(error_text).unwrap_or_else(|| "Pending DNF5 Key".into()),
                user_ids: vec!["Inspect full key metadata from repository before trusting".into()],
                key_fingerprint: extract_fingerprint_hint(error_text)
                    .unwrap_or_else(|| "Fingerprint provided by dnf5daemon on next prompt".into()),
                key_url: extract_url_hint(error_text)
                    .unwrap_or_else(|| "file:///usr/share/pki/rpm-gpg/".into()),
                timestamp: 0,
            },
        });
    }

    // 4. Media codecs / OpenH264
    if lower.contains("openh264")
        || lower.contains("codec")
        || lower.contains("h264")
        || lower.contains("gstreamer")
        || lower.contains("fedora-third-party")
    {
        return Some(FixItScenario::MediaCodecsAndThirdParty {
            context_note: Some(error_text.trim().to_string()),
        });
    }

    // 5. Blurry Electron / XWayland display scaling
    if lower.contains("electron")
        || lower.contains("xwayland")
        || lower.contains("ozone")
        || lower.contains("blurry")
    {
        let app_id = target_hint
            .filter(|s| !s.is_empty())
            .unwrap_or("org.example.ElectronApp")
            .to_string();
        return Some(FixItScenario::BlurryElectronWayland {
            display_name: app_id.rsplit('.').next().unwrap_or(&app_id).to_string(),
            app_id,
        });
    }

    // 1. Generic DNF5 package conflict
    if lower.contains("conflict")
        || lower.contains("obsolete")
        || lower.contains("allow_erasing")
        || lower.contains("cannot install both")
        || lower.contains("nothing provides")
        || lower.contains("problem ")
    {
        let targets = target_hint.map(|t| vec![t.to_string()]).unwrap_or_default();
        return Some(FixItScenario::DnfConflict {
            targets,
            summary: "DNF5 reported a package dependency or file conflict.".to_string(),
            problems: error_text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(12)
                .map(ToString::to_string)
                .collect(),
        });
    }

    None
}

/// Build the Flatpak override diff for fixing blurry Electron apps on scaled Wayland displays.
///
/// - Safe default (`hardened_wayland_only == false`): sets `ELECTRON_OZONE_PLATFORM_HINT=auto`
///   and ensures `sockets=wayland;fallback-x11;` so older/legacy Electron apps never crash.
/// - Explicit hardened opt-in (`hardened_wayland_only == true`): sets
///   `ELECTRON_OZONE_PLATFORM_HINT=wayland`, `sockets=wayland`, and removes `x11` & `fallback-x11`.
pub fn build_electron_wayland_override_diff(hardened_wayland_only: bool) -> PermissionOverrideDiff {
    let mut env_set = BTreeMap::new();
    if hardened_wayland_only {
        env_set.insert(
            "ELECTRON_OZONE_PLATFORM_HINT".to_string(),
            "wayland".to_string(),
        );
        PermissionOverrideDiff {
            sockets_add: vec!["wayland".to_string()],
            sockets_remove: vec!["x11".to_string(), "fallback-x11".to_string()],
            env_set,
            ..PermissionOverrideDiff::default()
        }
    } else {
        env_set.insert(
            "ELECTRON_OZONE_PLATFORM_HINT".to_string(),
            "auto".to_string(),
        );
        PermissionOverrideDiff {
            sockets_add: vec!["wayland".to_string(), "fallback-x11".to_string()],
            env_set,
            ..PermissionOverrideDiff::default()
        }
    }
}

/// Format a 40-character hexadecimal OpenPGP fingerprint into readable 4-character blocks.
pub fn format_gpg_fingerprint(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if clean.len() < 16 {
        return raw.trim().to_string();
    }
    clean
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns `true` when a [`GpgKeyImportRequest`] is an informational preview placeholder rather
/// than a real pending key import from a live DNF5 transaction.
pub fn is_gpg_preview_placeholder(req: &GpgKeyImportRequest) -> bool {
    let hex_only: String = req
        .key_fingerprint
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    let all_zeros = !hex_only.is_empty() && hex_only.chars().all(|c| c == '0');
    let not_valid_fp = hex_only.len() < 16;
    all_zeros
        || not_valid_fp
        || (req.session_path.is_empty()
            && matches!(
                req.key_id.as_str(),
                "FEDORA-RPM-GPG" | "Pending DNF5 Key" | "No Pending Key"
            ))
}

fn build_footer_bar() -> gtk4::Box {
    gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(16)
        .margin_end(16)
        .build()
}

fn build_copyable_command_row(cmd: &str, toast_overlay: &adw::ToastOverlay) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    let lbl = gtk4::Label::builder()
        .label(cmd)
        .tooltip_text(cmd)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["boreal-code", "jx-mono"])
        .build();
    let copy_btn = gtk4::Button::builder()
        .label("Copy Command")
        .tooltip_text("Copy shell command to clipboard")
        .valign(gtk4::Align::Center)
        .build();
    {
        let lbl_c = lbl.clone();
        let to_c = toast_overlay.clone();
        copy_btn.connect_clicked(move |btn| {
            let text = lbl_c.text();
            btn.clipboard().set_text(&text);
            to_c.add_toast(plain_toast("Copied command to clipboard"));
        });
    }
    row.append(&lbl);
    row.append(&copy_btn);
    row
}

/// Present a dedicated Fix-It Recovery `adw::Dialog` for a specific [`FixItScenario`].
pub fn open_fixit_dialog(ctx: &Rc<AppContext>, scenario: FixItScenario, callbacks: FixItCallbacks) {
    let title = scenario.dialog_title();
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();
    let footer = build_footer_bar();
    let host_mode = current_fixit_host_mode(ctx);

    let (dialog, toast_overlay) = present_jx_dialog(ctx, title, 660, 520, &body, Some(&footer));

    if !workflow_available_on_host(host_mode, &scenario) {
        build_fedora_only_unavailable_ui(&dialog, &body, &footer, &scenario);
        return;
    }

    match scenario {
        FixItScenario::DnfConflict {
            targets,
            summary,
            problems,
        } => build_dnf_conflict_ui(
            ctx,
            &dialog,
            &toast_overlay,
            &body,
            &footer,
            targets,
            summary,
            problems,
        ),
        FixItScenario::LowDiskSpace {
            mount_point,
            detail,
        } => build_low_disk_space_ui(
            ctx,
            &dialog,
            &toast_overlay,
            &body,
            &footer,
            mount_point,
            detail,
            callbacks.on_retry,
        ),
        FixItScenario::UntrustedGpgKey { request } => {
            build_untrusted_gpg_ui(
                ctx,
                &dialog,
                &toast_overlay,
                &body,
                &footer,
                request,
                callbacks.on_gpg_decision,
            );
        }
        FixItScenario::MediaCodecsAndThirdParty { context_note } => {
            build_media_codecs_ui(ctx, &dialog, &toast_overlay, &body, &footer, context_note);
        }
        FixItScenario::BlurryElectronWayland {
            app_id,
            display_name,
        } => build_blurry_electron_ui(
            ctx,
            &dialog,
            &toast_overlay,
            &body,
            &footer,
            app_id,
            display_name,
        ),
        FixItScenario::BrokenCoprRepo {
            repo_ids,
            error_detail,
        } => build_broken_copr_ui(
            ctx,
            &dialog,
            &toast_overlay,
            &body,
            &footer,
            repo_ids,
            error_detail,
            callbacks.on_retry,
        ),
    }
}

/// Present the central Fix-It Recovery Hub allowing the user to launch any of the 6 workflows.
pub fn open_fixit_hub_dialog(ctx: &Rc<AppContext>) {
    let host_mode = current_fixit_host_mode(ctx);
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    body.append(&jx_section_overline("TROUBLESHOOTING"));
    body.append(
        &gtk4::Label::builder()
            .label("Choose a recovery tool below. Every fix previews changes before writing to your system.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );

    let group = plain_pref_group("Recovery Tools", None);

    // Filter to ENABLED COPR repositories only (Fedora-only; skip repo scanning elsewhere)
    let enabled_copr_repos: Vec<String> = if host_mode.is_fedora_family() {
        Dnf5Backend::scan_repo_files()
            .into_iter()
            .filter(|r| r.enabled && r.id.to_ascii_lowercase().contains("copr"))
            .map(|r| r.id)
            .collect()
    } else {
        Vec::new()
    };

    let workflows: Vec<(&str, &str, &str, FixItScenario)> = vec![
        (
            "DNF5 Package Conflict",
            "Run a dry-run swap preview without removing protected desktop packages.",
            "boreal-package-symbolic",
            FixItScenario::DnfConflict {
                targets: Vec::new(),
                summary: "Preview a safe DNF5 conflict resolution using dry-run solving."
                    .to_string(),
                problems: Vec::new(),
            },
        ),
        (
            "Low /boot or /var Disk Space",
            "Scan unused Flatpak runtimes, orphaned ~/.var/app residuals, and old kernels to reclaim space.",
            "boreal-storage-symbolic",
            FixItScenario::LowDiskSpace {
                mount_point: "/var".to_string(),
                detail: "Check live space on /boot and /var and safely clean unused runtimes and orphans."
                    .to_string(),
            },
        ),
        (
            "Untrusted Repository GPG Key",
            "Inspect host OpenPGP keyrings and preview how repository signing keys are verified.",
            "boreal-key-symbolic",
            FixItScenario::UntrustedGpgKey {
                request: GpgKeyImportRequest {
                    session_path: String::new(),
                    key_id: "No Pending Key".to_string(),
                    user_ids: vec![
                        "Real key UIDs appear automatically when DNF5 encounters an untrusted repository key."
                            .to_string(),
                    ],
                    key_fingerprint: "No pending repository key import".to_string(),
                    key_url: "file:///usr/share/pki/rpm-gpg/".to_string(),
                    timestamp: 0,
                },
            },
        ),
        (
            "Fedora Media Codecs & Third-Party Repos",
            "Enable Cisco OpenH264 and configure Fedora Workstation third-party repositories.",
            "boreal-media-symbolic",
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
        ),
        (
            "Blurry Electron App on Scaled Wayland",
            "Apply ELECTRON_OZONE_PLATFORM_HINT=auto with Wayland and X11 fallback per Flatpak.",
            "boreal-wayland-symbolic",
            FixItScenario::BlurryElectronWayland {
                app_id: String::new(),
                display_name: String::new(),
            },
        ),
        (
            "Broken / 404 COPR Repo After Upgrade",
            "Temporarily disable failing COPR repositories blocking updates after a Fedora release upgrade.",
            "boreal-globe-symbolic",
            FixItScenario::BrokenCoprRepo {
                repo_ids: enabled_copr_repos,
                error_detail: "COPR repositories can return HTTP 404 immediately after a Fedora release upgrade until maintainers enable the new chroot."
                    .to_string(),
            },
        ),
    ];

    let footer = build_footer_bar();
    let close_btn = gtk4::Button::builder().label("Close").build();
    footer.append(&close_btn);

    let (dialog, _toast_overlay) = present_jx_dialog(
        ctx,
        "Boreal Fix-It Recovery Assistant",
        640,
        520,
        &body,
        Some(&footer),
    );

    {
        let dlg_c = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg_c.close();
        });
    }

    let mut hid_fedora_only_workflow = false;
    for (title, sub, icon, scenario) in workflows {
        if !workflow_available_on_host(host_mode, &scenario) {
            hid_fedora_only_workflow = true;
            continue;
        }
        let row = plain_action_row(title, Some(sub));
        row.set_activatable(true);
        row.add_prefix(&gtk4::Image::from_icon_name(icon));
        row.add_suffix(&gtk4::Image::from_icon_name(
            "boreal-chevron-right-symbolic",
        ));

        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        row.connect_activated(move |_| {
            dlg_c.close();
            open_fixit_dialog(&ctx_c, scenario.clone(), FixItCallbacks::default());
        });
        group.add(&row);
    }

    if hid_fedora_only_workflow {
        body.append(&jx_alert(
            "info",
            "boreal-info-symbolic",
            "Fedora-Only Workflows Hidden",
            Some("DNF5 package conflict, Fedora media codecs & third-party repos, and COPR repository recovery are Fedora-only recovery workflows and are unavailable on this host."),
        ));
    }
    body.append(&group);
}

// ============================================================================
// Workflow 1: Generic DNF5 Package Conflict
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_dnf_conflict_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    targets: Vec<String>,
    summary: String,
    problems: Vec<String>,
) {
    body.append(&jx_section_overline("PACKAGE CONFLICT"));
    body.append(&jx_alert(
        "info",
        "boreal-info-symbolic",
        "Read-Only Secondary Dry-Run Solver",
        Some("Boreal resolves DNF5 conflicts dynamically via a secondary dry-run and blocks protected package removals."),
    ));

    body.append(
        &gtk4::Label::builder()
            .label(&summary)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["body"])
            .build(),
    );

    let initial_targets = targets.join(" ");
    let pkg_entry = plain_entry_row(
        "Target RPM Package(s) (space-separated)",
        if initial_targets.is_empty() {
            None
        } else {
            Some(&initial_targets)
        },
    );
    let input_group = plain_pref_group(
        "Generic Secondary Dry-Run Solver",
        Some("Tests allow_erasing=true in a read-only DNF5 session without modifying your system."),
    );
    input_group.add(&pkg_entry);
    body.append(&input_group);

    if !problems.is_empty() {
        let prob_group = plain_pref_group("Reported Solver Diagnostics", None);
        for p in problems.iter().take(10) {
            let row = plain_action_row(p, None);
            row_icon(&row, "boreal-warning-symbolic");
            row.add_css_class("caption");
            prob_group.add(&row);
        }
        body.append(&prob_group);
    }

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    let preview_btn = gtk4::Button::builder()
        .label("Preview Safe Swap")
        .css_classes(["suggested-action"])
        .build();
    {
        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        let to_c = toast_overlay.clone();
        let entry_c = pkg_entry.clone();
        let status_c = status_lbl.clone();
        preview_btn.connect_clicked(move |btn| {
            let parsed_targets: Vec<String> = entry_c
                .text()
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            if parsed_targets.is_empty() {
                let msg =
                    "Enter at least one RPM package name to run a secondary dry-run swap preview.";
                status_c.set_label(msg);
                to_c.add_toast(plain_toast(msg));
                return;
            }
            btn.set_sensitive(false);
            status_c.set_label("Running generic DNF5 dry-run with allow_erasing=true…");

            let ctx_weak = Rc::downgrade(&ctx_c);
            let dlg_weak = dlg_c.downgrade();
            let to_weak = to_c.downgrade();
            let btn_weak = btn.downgrade();
            let status_weak = status_c.downgrade();
            let targets_bg = parsed_targets.clone();
            let targets_ui = parsed_targets;

            ctx_c.spawn_bg(
                async move {
                    let mut req = TxRequest::install(targets_bg);
                    req.allow_erasing = true;
                    req.install_weak_deps = Some(true);
                    Dnf5Backend::new().plan_goal(&req).await
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let Some(ctx) = ctx_weak.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(resolved) => {
                            if let Some(d) = dlg_weak.upgrade() {
                                d.close();
                            }
                            let mut items = Vec::new();
                            for d in &resolved.deltas {
                                let act = d.action.to_ascii_lowercase();
                                let section = if act.contains("remove") || act.contains("erase") {
                                    TxDiffSection::Removing
                                } else if act.contains("replace")
                                    || act.contains("upgrade")
                                    || act.contains("downgrade")
                                    || act.contains("obsolete")
                                {
                                    TxDiffSection::Replacing
                                } else {
                                    TxDiffSection::Installing
                                };
                                items.push(TxDiffItem {
                                    section,
                                    name: format!("{} ({})", d.name, d.arch),
                                    detail: match &d.from_evr {
                                        Some(old) => format!("{old} -> {} · {}", d.evr, d.repo_id),
                                        None => format!("{} · {}", d.evr, d.repo_id),
                                    },
                                    download_bytes: d.download_bytes,
                                    disk_delta_bytes: if section == TxDiffSection::Removing {
                                        -(d.install_bytes as i64)
                                    } else {
                                        d.install_bytes as i64
                                    },
                                });
                            }
                            let spec = TxPreviewSpec {
                                title: format!("Safe Swap Preview — {}", targets_ui.join(", ")),
                                subtitle: "Verified via generic DNF5 dry-run (--allow-replace). Review every removed/replaced package carefully.".to_string(),
                                action: TxActionKind::RpmInstall {
                                    targets: targets_ui,
                                    allow_replace: true,
                                },
                                items,
                                total_download_bytes: resolved.total_download_bytes,
                                net_disk_delta_bytes: resolved.net_install_bytes,
                                supports_recommends_toggle: true,
                                initial_include_recommends: true,
                                primary_button_label: "Apply Safe Swap".to_string(),
                                destructive: false,
                            };
                            open_tx_dialog(&ctx, spec);
                        }
                        Err(plan_fail) => {
                            let msg = format!(
                                "Dry-run could not find a safe swap: {}",
                                plan_fail.summary
                            );
                            if let Some(lbl) = status_weak.upgrade() {
                                lbl.set_label(&msg);
                            }
                            if let Some(to) = to_weak.upgrade() {
                                to.add_toast(plain_toast(&msg));
                            }
                        }
                    }
                },
            );
        });
    }
    footer.append(&close_btn);
    footer.append(&preview_btn);
}

// ============================================================================
// Workflow 2: Low /boot or /var Disk Space
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_low_disk_space_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    mount_point: String,
    detail: String,
    on_retry: Option<Rc<dyn Fn()>>,
) {
    body.append(&jx_section_overline("DISK SPACE RECOVERY"));
    body.append(&jx_alert(
        "warning",
        "boreal-storage-symbolic",
        &format!("Low Disk Space on {mount_point}"),
        Some(&detail),
    ));

    let findings_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    let loading_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    loading_row.append(&gtk4::Spinner::builder().spinning(true).build());
    let is_fedora_host = current_fixit_host_mode(ctx).is_fedora_family();
    loading_row.append(&gtk4::Label::new(Some(if is_fedora_host {
        "Scanning unused Flatpak runtimes, orphaned ~/.var/app directories, and installed kernels…"
    } else {
        "Scanning unused Flatpak runtimes and orphaned ~/.var/app directories…"
    })));
    findings_box.append(&loading_row);
    body.append(&findings_box);

    let cb_runtimes = gtk4::CheckButton::builder()
        .label("Clean unused Flatpak runtimes (user & system)")
        .active(true)
        .build();
    let cb_orphans = gtk4::CheckButton::builder()
        .label("Delete orphaned ~/.var/app residual directories (requires confirmation)")
        .active(true)
        .build();
    let cb_media_cache = gtk4::CheckButton::builder()
        .label("Prune Boreal local thumbnail cache")
        .active(true)
        .build();

    let opts_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    opts_box.append(&cb_runtimes);
    opts_box.append(&cb_orphans);
    opts_box.append(&cb_media_cache);
    body.append(&opts_box);

    let scanned_orphans: Rc<RefCell<Vec<OrphanedAppData>>> = Rc::new(RefCell::new(Vec::new()));
    let scan_complete = Rc::new(Cell::new(false));

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    let free_btn = gtk4::Button::builder()
        .label(if on_retry.is_some() {
            "Free Space & Retry"
        } else {
            "Free Selected Space"
        })
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();

    // Background scan of disk space, orphans, duplicate runtimes, and old kernels
    {
        let findings_weak = findings_box.downgrade();
        let orphans_store = Rc::clone(&scanned_orphans);
        let done_flag = Rc::clone(&scan_complete);
        let free_btn_weak = free_btn.downgrade();
        let mp = mount_point.clone();
        let fedora_bg = is_fedora_host;
        ctx.spawn_bg(
            async move {
                let fp = FlatpakBackend::new();
                let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
                let dup_rt = fp.calculate_cross_scope_runtime_cost().ok();
                // `rpm -q kernel-core` is Fedora/RPM-only; skip it on unsupported hosts.
                let kernels = if fedora_bg {
                    list_installed_kernels().await
                } else {
                    Vec::new()
                };
                let df_line = read_df_free_line(&mp).await;
                (orphans, dup_rt, kernels, df_line)
            },
            move |(orphans, dup_rt, kernels, df_line)| {
                let orphan_count = orphans.len();
                let orphan_bytes: u64 = orphans.iter().map(|o| o.bytes).sum();
                *orphans_store.borrow_mut() = orphans.clone();
                done_flag.set(true);
                if let Some(btn) = free_btn_weak.upgrade() {
                    btn.set_sensitive(true);
                }
                let Some(fb) = findings_weak.upgrade() else {
                    return;
                };
                while let Some(ch) = fb.first_child() {
                    fb.remove(&ch);
                }
                let g = plain_pref_group("Reclaimable Space Analysis", None);
                if let Some(df) = df_line {
                    let row = plain_action_row("Filesystem Free Space", Some(&df));
                    row_icon(&row, "boreal-storage-symbolic");
                    row.add_css_class("jx-mono");
                    g.add(&row);
                }
                let orphan_detail = if orphans.is_empty() {
                    "0 orphaned ~/.var/app directories detected.".to_string()
                } else {
                    let names: Vec<&str> =
                        orphans.iter().take(6).map(|o| o.app_id.as_str()).collect();
                    let extra = orphans.len().saturating_sub(6);
                    let suffix = if extra > 0 {
                        format!(", +{extra} more")
                    } else {
                        String::new()
                    };
                    format!(
                        "{orphan_count} folder(s) · {} ({}{suffix})",
                        format_bytes(orphan_bytes),
                        names.join(", ")
                    )
                };
                {
                    let r = plain_action_row("Orphaned ~/.var/app Data", Some(&orphan_detail));
                    row_icon(&r, "boreal-folder-symbolic");
                    g.add(&r);
                }

                let wasted = dup_rt
                    .as_ref()
                    .map(|r| (r.duplicates.len(), r.total_wasted_bytes))
                    .unwrap_or((0, 0));
                {
                    let r = plain_action_row(
                    "Duplicate / Unused Flatpak Runtimes",
                    Some(&format!(
                        "{} cross-scope duplicate(s) · {} reclaimable",
                        wasted.0,
                        format_bytes(wasted.1)
                    )),
                    );
                    row_icon(&r, "boreal-package-symbolic");
                    g.add(&r);
                }

                if is_fedora_host {
                    let kernel_sub = if kernels.len() > 2 {
                        format!(
                            "{} kernel packages installed ({}). To prune old /boot kernels safely: sudo dnf5 remove --oldinstallonly",
                            kernels.len(),
                            kernels.join(", ")
                        )
                    } else {
                        format!(
                            "{} kernel package(s) installed (within standard Fedora installonly_limit).",
                            kernels.len()
                        )
                    };
                    let r = plain_action_row("Installed Kernels (/boot)", Some(&kernel_sub));
                    row_icon(&r, "boreal-snapshot-symbolic");
                    g.add(&r);
                } else {
                    let r = plain_action_row(
                        "Installed Kernels",
                        Some("Use your distribution's package manager to review and remove old kernels."),
                    );
                    row_icon(&r, "boreal-snapshot-symbolic");
                    g.add(&r);
                }
                fb.append(&g);
            },
        );
    }

    let run_cleanup: Rc<dyn Fn(bool, bool, bool, Vec<PathBuf>)> = {
        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        let to_c = toast_overlay.clone();
        let btn_c = free_btn.clone();
        let status_c = status_lbl.clone();
        let orphans_store = Rc::clone(&scanned_orphans);
        let retry_cb = on_retry.clone();

        Rc::new(move |do_rt, do_or, do_mc, approved_orphan_paths| {
            btn_c.set_sensitive(false);
            status_c.set_label("Reclaiming disk space…");
            let media_dir = ctx_c.paths.media_cache_dir();
            let job_id = ctx_c.start_activity("Free disk space (Fix-It)", "cleanup");

            let ctx_weak = Rc::downgrade(&ctx_c);
            let dlg_weak = dlg_c.downgrade();
            let to_weak = to_c.downgrade();
            let btn_weak = btn_c.downgrade();
            let status_weak = status_c.downgrade();
            let orphans_clear = Rc::clone(&orphans_store);
            let retry_after = retry_cb.clone();

            ctx_c.spawn_bg(
                async move {
                    let mut notes = Vec::new();
                    let fp = FlatpakBackend::new();
                    if do_rt {
                        let user_res = fp.uninstall_unused(InstallScope::User).await;
                        let sys_res = fp.uninstall_unused(InstallScope::System).await;
                        match (user_res, sys_res) {
                            (Ok(_), Ok(_)) => {
                                notes.push("pruned unused Flatpak runtimes (user & system)".into())
                            }
                            (Err(eu), Ok(_)) => notes
                                .push(format!("pruned system runtimes; user scope warning: {eu}")),
                            (Ok(_), Err(es)) => notes
                                .push(format!("pruned user runtimes; system scope warning: {es}")),
                            (Err(eu), Err(es)) => notes
                                .push(format!("runtime prune errors (user: {eu}; system: {es})")),
                        }
                    }
                    let mut removed_paths = Vec::new();
                    if do_or && !approved_orphan_paths.is_empty() {
                        let var_app_root = fp.paths().var_app_dir.clone();
                        let mut removed = 0usize;
                        for p in approved_orphan_paths {
                            if p.parent() == Some(var_app_root.as_path())
                                && std::fs::remove_dir_all(&p).is_ok()
                            {
                                removed += 1;
                                removed_paths.push(p);
                            }
                        }
                        notes.push(format!("cleaned {removed} orphaned ~/.var/app folder(s)"));
                    }
                    if do_mc && media_dir.is_dir() {
                        let _ = std::fs::remove_dir_all(&media_dir);
                        let _ = std::fs::create_dir_all(&media_dir);
                        notes.push("cleared Boreal media thumbnail cache".to_string());
                    }
                    if notes.is_empty() {
                        notes.push("no cleanup actions selected".to_string());
                    }
                    (notes.join("; "), removed_paths)
                },
                move |(summary, removed_paths)| {
                    if !removed_paths.is_empty() {
                        orphans_clear
                            .borrow_mut()
                            .retain(|o| !removed_paths.contains(&o.path));
                    }
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(lbl) = status_weak.upgrade() {
                        lbl.set_label(&format!("Completed: {summary}"));
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        ctx.finish_activity(job_id, true, &summary);
                        if retry_after.is_some() {
                            ctx.toast(&format!("Freed space: {summary}"));
                        } else if let Some(to) = to_weak.upgrade() {
                            to.add_toast(plain_toast(&format!("Freed space: {summary}")));
                        } else {
                            ctx.toast(&format!("Freed space: {summary}"));
                        }
                    }
                    if let Some(cb) = retry_after {
                        if let Some(d) = dlg_weak.upgrade() {
                            d.close();
                        }
                        cb();
                    }
                },
            );
        })
    };

    {
        let orphans_ref = Rc::clone(&scanned_orphans);
        let done_ref = Rc::clone(&scan_complete);
        let cb_rt = cb_runtimes.clone();
        let cb_or = cb_orphans.clone();
        let cb_mc = cb_media_cache.clone();
        let run_c = Rc::clone(&run_cleanup);
        let dlg_c = dialog.clone();
        let to_c = toast_overlay.clone();

        free_btn.connect_clicked(move |_| {
            if !done_ref.get() {
                to_c.add_toast(plain_toast("Waiting for storage scan to complete…"));
                return;
            }
            let do_rt = cb_rt.is_active();
            let do_or = cb_or.is_active();
            let do_mc = cb_mc.is_active();
            if !do_rt && !do_or && !do_mc {
                to_c.add_toast(plain_toast("Select at least one cleanup option first."));
                return;
            }

            let orphans_list = orphans_ref.borrow().clone();
            if do_or && !orphans_list.is_empty() {
                let total_bytes: u64 = orphans_list.iter().map(|o| o.bytes).sum();
                let mut lines: Vec<String> = orphans_list
                    .iter()
                    .take(12)
                    .map(|o| format!("• {} ({})", o.app_id, format_bytes(o.bytes)))
                    .collect();
                if orphans_list.len() > 12 {
                    lines.push(format!("• … and {} more folder(s)", orphans_list.len() - 12));
                }
                let confirm_body = format!(
                    "Permanently delete {} orphaned ~/.var/app folder(s) ({})?\n\n{}\n\nThis cannot be undone.",
                    orphans_list.len(),
                    format_bytes(total_bytes),
                    lines.join("\n")
                );
                let confirm =
                    plain_alert_dialog("Confirm Orphaned App Data Deletion", &confirm_body);
                confirm.add_responses(&[
                    ("cancel", "Cancel"),
                    ("delete", "Delete Permanently"),
                ]);
                confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                confirm.set_default_response(Some("cancel"));
                confirm.set_close_response("cancel");

                let approved_paths: Vec<PathBuf> =
                    orphans_list.into_iter().map(|o| o.path).collect();
                let run_confirmed = Rc::clone(&run_c);
                confirm.connect_response(None, move |_, resp| {
                    if resp == "delete" {
                        run_confirmed(do_rt, true, do_mc, approved_paths.clone());
                    }
                });
                confirm.present(Some(&dlg_c));
            } else {
                run_c(do_rt, false, do_mc, Vec::new());
            }
        });
    }

    footer.append(&close_btn);
    footer.append(&free_btn);
}

// ============================================================================
// Workflow 3: Untrusted Repository GPG Key (Strictly Fail-Closed)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_untrusted_gpg_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    _toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    request: GpgKeyImportRequest,
    on_decision: Option<Rc<dyn Fn(bool)>>,
) {
    body.append(&jx_section_overline("OPENPGP KEY VERIFICATION"));

    let is_fedora_host = current_fixit_host_mode(ctx).is_fedora_family();
    let is_preview = is_gpg_preview_placeholder(&request);
    if is_preview {
        body.append(&jx_alert(
            "info",
            "boreal-info-symbolic",
            "Automatic GPG Approval Preview",
            Some(if is_fedora_host {
                "No repository GPG key import is currently pending. Real GPG key approval triggers automatically during a transaction when DNF5 encounters an untrusted key."
            } else {
                "No repository GPG key import is currently pending. Real GPG key approval triggers automatically during a package transaction when an untrusted repository signing key is encountered."
            }),
        ));
    } else {
        body.append(&jx_alert(
            "warning",
            "boreal-key-symbolic",
            "Verify Full OpenPGP Fingerprint Before Trusting",
            Some("Never trust an unverified OpenPGP key. Compare the full fingerprint below against the vendor's HTTPS site. Closing this dialog fails closed and aborts the transaction."),
        ));
    }

    let fp_formatted = format_gpg_fingerprint(&request.key_fingerprint);
    let uids = if request.user_ids.is_empty() {
        "(none declared)".to_string()
    } else {
        request.user_ids.join("\n")
    };
    let ts_label = if request.timestamp > 0 {
        format_timestamp_short(request.timestamp)
    } else {
        "Not provided".to_string()
    };

    let group = plain_pref_group(
        "OpenPGP Key Inspection",
        Some("Boreal fails closed unless you explicitly approve this key."),
    );

    let key_id_row = plain_action_row("Key ID", Some(&request.key_id));
    row_icon(&key_id_row, "boreal-key-symbolic");
    key_id_row.add_css_class("jx-mono");
    group.add(&key_id_row);
    {
        let r = plain_action_row("User ID (UID)", Some(&uids));
        row_icon(&r, "boreal-community-symbolic");
        group.add(&r);
    }
    {
        let r = plain_action_row("Key Source URL", Some(&request.key_url));
        row_icon(&r, "boreal-globe-symbolic");
        group.add(&r);
    }
    {
        let r = plain_action_row("Creation Timestamp", Some(&ts_label));
        row_icon(&r, "boreal-history-symbolic");
        group.add(&r);
    }
    body.append(&group);

    let fp_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    fp_card.append(&jx_section_overline("FULL OPENPGP FINGERPRINT"));
    fp_card.append(
        &gtk4::Label::builder()
            .label(&fp_formatted)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .selectable(true)
            .css_classes(["boreal-code", "jx-mono"])
            .build(),
    );
    body.append(&fp_card);

    let keyring = Dnf5Backend::scan_gpg_keyrings();
    let keyring_summary = if is_fedora_host {
        format!(
            "System keyring: {} official Fedora keys ({}), {} local keys ({})",
            keyring.fedora_keys.len(),
            keyring.primary_dir.display(),
            keyring.local_keys.len(),
            keyring.fallback_dir.display()
        )
    } else {
        format!(
            "System keyring inspected: {} local keys ({})",
            keyring.local_keys.len(),
            keyring.fallback_dir.display()
        )
    };
    body.append(&build_pill(&keyring_summary, "pill-muted", None));

    // Strictly fail-closed decision guard: Esc / X / backdrop close ALWAYS invokes on_decision(false)!
    let decided = Rc::new(Cell::new(false));
    {
        let decided_cl = Rc::clone(&decided);
        let cb_cl = on_decision.clone();
        dialog.connect_closed(move |_| {
            if !decided_cl.replace(true)
                && let Some(ref f) = cb_cl
            {
                f(false);
            }
        });
    }

    let abort_btn = gtk4::Button::builder()
        .label(if is_preview { "Close" } else { "Abort" })
        .css_classes(if is_preview {
            &[][..]
        } else {
            &["destructive-action"][..]
        })
        .build();
    {
        let dlg = dialog.clone();
        let ctx_a = Rc::clone(ctx);
        let cb = on_decision.clone();
        let decided_a = Rc::clone(&decided);
        abort_btn.connect_clicked(move |_| {
            if !decided_a.replace(true)
                && let Some(ref f) = cb
            {
                f(false);
            }
            if !is_preview {
                ctx_a.toast("GPG key rejected — transaction aborted safely.");
            }
            dlg.close();
        });
    }

    let trust_btn = gtk4::Button::builder()
        .label("Trust & Import Key")
        .tooltip_text(if is_preview {
            "Disabled in preview — real GPG approval triggers automatically during a transaction"
        } else {
            "Approve this verified OpenPGP key and continue the transaction"
        })
        .css_classes(["suggested-action"])
        .sensitive(!is_preview)
        .build();
    {
        let dlg = dialog.clone();
        let ctx_t = Rc::clone(ctx);
        let key_id = request.key_id.clone();
        let cb = on_decision;
        let decided_t = Rc::clone(&decided);
        trust_btn.connect_clicked(move |_| {
            if is_preview {
                return;
            }
            if !decided_t.replace(true)
                && let Some(ref f) = cb
            {
                f(true);
            }
            ctx_t.log_activity(format!("[fixit] User approved GPG key {key_id}"));
            ctx_t.toast(&format!("Trusted GPG key {key_id} — continuing."));
            dlg.close();
        });
    }

    footer.append(&abort_btn);
    footer.append(&trust_btn);
}

// ============================================================================
// Workflow 4: Fedora Media Codecs & Third-Party Repos (100% Fedora-Legal!)
// ============================================================================

fn build_media_codecs_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    context_note: Option<String>,
) {
    if !show_media_codecs_on_host(current_fixit_host_mode(ctx)) {
        let scenario = FixItScenario::MediaCodecsAndThirdParty { context_note };
        build_fedora_only_unavailable_ui(dialog, body, footer, &scenario);
        return;
    }

    body.append(&jx_section_overline("MEDIA CODECS & REPOSITORIES"));
    body.append(&jx_alert(
        "info",
        "boreal-media-symbolic",
        "100% Fedora-Legal Media Guidance",
        Some("Uses Fedora's official Cisco OpenH264 repository and fedora-third-party. Flatpak apps from Flathub ship sandboxed FFmpeg/VA-API runtime extensions automatically."),
    ));
    body.append(&crate::views::widgets::contextual_notice_alert(
        boreal_core::notices::ContextualNoticeKind::ThirdPartyRepository,
    ));

    if let Some(note) = context_note
        && !note.trim().is_empty()
    {
        body.append(
            &gtk4::Label::builder()
                .label(&note)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }

    let repos = Dnf5Backend::scan_repo_files();
    let openh264_enabled = repos
        .iter()
        .find(|r| r.id == "fedora-cisco-openh264")
        .is_some_and(|r| r.enabled);

    let group = plain_pref_group(
        "Official Fedora Media & Third-Party Sources",
        Some(
            "Manage Fedora-approved media codec and curated third-party repository configuration.",
        ),
    );

    let h264_row = plain_action_row(
        "Cisco OpenH264 Repository (fedora-cisco-openh264)",
        Some(
            "Provides Fedora-approved H.264 video decode/encode binaries distributed directly by Cisco.",
        ),
    );
    let h264_pill = build_pill(
        if openh264_enabled {
            "Enabled"
        } else {
            "Disabled"
        },
        if openh264_enabled {
            "pill-safe"
        } else {
            "pill-warn"
        },
        None,
    );
    h264_row.add_suffix(&h264_pill);

    let enable_h264_btn = gtk4::Button::builder()
        .label("Enable Cisco OpenH264")
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .sensitive(!openh264_enabled)
        .build();
    row_icon(&h264_row, "boreal-media-symbolic");
    h264_row.add_suffix(&enable_h264_btn);
    group.add(&h264_row);

    let tp_row = plain_action_row(
        "Fedora Third-Party Repositories (fedora-third-party)",
        Some(
            "Official Fedora Workstation mechanism to enable curated vendor repositories (Flathub, NVIDIA driver, Steam, PyCharm).",
        ),
    );
    let tp_pill = build_pill("Inspect", "pill-muted", None);
    tp_row.add_suffix(&tp_pill);
    let tp_btn = gtk4::Button::builder()
        .label("Configure Fedora Third-Party…")
        .valign(gtk4::Align::Center)
        .build();
    row_icon(&tp_row, "boreal-repo-symbolic");
    tp_row.add_suffix(&tp_btn);
    group.add(&tp_row);

    body.append(&group);

    // Selectable, copyable manual commands with dedicated Copy buttons
    let cmds_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    cmds_box.append(&jx_section_overline("CLI COMMANDS"));
    cmds_box.append(&build_copyable_command_row(
        "sudo dnf5 config-manager setopt fedora-cisco-openh264.enabled=1",
        toast_overlay,
    ));
    cmds_box.append(&build_copyable_command_row(
        "sudo fedora-third-party enable && sudo fedora-third-party refresh",
        toast_overlay,
    ));
    body.append(&cmds_box);

    let output_buf = gtk4::TextBuffer::new(None);
    let output_view = gtk4::TextView::builder()
        .buffer(&output_buf)
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .build();
    let output_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(110)
        .child(&output_view)
        .css_classes(["boreal-console"])
        .build();
    body.append(&output_scroll);

    let action_in_flight = Rc::new(Cell::new(false));

    {
        let ctx_c = Rc::clone(ctx);
        let buf = output_buf.clone();
        let pill = h264_pill.clone();
        let to_c = toast_overlay.clone();
        let busy = Rc::clone(&action_in_flight);
        let tp_btn_c = tp_btn.clone();

        enable_h264_btn.connect_clicked(move |btn| {
            if !show_media_codecs_on_host(current_fixit_host_mode(&ctx_c)) {
                buf.set_text(
                    "This workflow is Fedora-only and unavailable on this host.\nNo commands were run and no system changes were made.\n",
                );
                return;
            }
            if busy.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            tp_btn_c.set_sensitive(false);
            buf.set_text(
                "Enabling fedora-cisco-openh264 via sudo dnf5 config-manager setopt…\n",
            );
            let buf_weak = buf.downgrade();
            let btn_weak = btn.downgrade();
            let tp_weak = tp_btn_c.downgrade();
            let pill_weak = pill.downgrade();
            let to_weak = to_c.downgrade();
            let busy_done = Rc::clone(&busy);
            let sudo = ctx_c.sudo();

            ctx_c.spawn_bg(
                async move {
                    let result = match sudo
                        .run_capture(
                            "dnf5",
                            &[
                                "config-manager",
                                "setopt",
                                "fedora-cisco-openh264.enabled=1",
                            ],
                        )
                        .await
                    {
                        Ok(stdout) => Ok(format!(
                            "Enabled fedora-cisco-openh264 successfully.\n{stdout}"
                        )),
                        Err(e) => Err(e.to_string()),
                    };
                    let now_enabled = Dnf5Backend::scan_repo_files()
                        .into_iter()
                        .find(|r| r.id == "fedora-cisco-openh264")
                        .is_some_and(|r| r.enabled);
                    (result, now_enabled)
                },
                move |(res, now_enabled)| {
                    busy_done.set(false);
                    if let Some(tb) = tp_weak.upgrade() {
                        tb.set_sensitive(true);
                    }
                    let enabled = now_enabled || res.is_ok();
                    if let Some(p) = pill_weak.upgrade() {
                        p.set_label(if enabled { "Enabled" } else { "Disabled" });
                        p.remove_css_class(if enabled { "pill-warn" } else { "pill-safe" });
                        p.add_css_class(if enabled { "pill-safe" } else { "pill-warn" });
                    }
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(!enabled);
                    }
                    let msg = match &res {
                        Ok(s) => s.clone(),
                        Err(e) => format!(
                            "{e}\n\nManual command:\nsudo dnf5 config-manager setopt fedora-cisco-openh264.enabled=1"
                        ),
                    };
                    if let Some(tb) = buf_weak.upgrade() {
                        tb.set_text(&msg);
                    }
                    if let Some(to) = to_weak.upgrade() {
                        to.add_toast(plain_toast(if res.is_ok() {
                            "Enabled Cisco OpenH264 repository"
                        } else {
                            "Could not enable OpenH264 automatically — use copyable CLI command above"
                        }));
                    }
                },
            );
        });
    }

    {
        let ctx_c = Rc::clone(ctx);
        let buf = output_buf.clone();
        let pill = tp_pill.clone();
        let to_c = toast_overlay.clone();
        let busy = Rc::clone(&action_in_flight);
        let h264_btn_c = enable_h264_btn.clone();

        tp_btn.connect_clicked(move |btn| {
            if !show_media_codecs_on_host(current_fixit_host_mode(&ctx_c)) {
                buf.set_text(
                    "This workflow is Fedora-only and unavailable on this host.\nNo commands were run and no system changes were made.\n",
                );
                return;
            }
            if busy.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let h264_was_sensitive = h264_btn_c.is_sensitive();
            h264_btn_c.set_sensitive(false);
            buf.set_text("Querying fedora-third-party list…\n");

            let buf_weak = buf.downgrade();
            let btn_weak = btn.downgrade();
            let h264_weak = h264_btn_c.downgrade();
            let pill_weak = pill.downgrade();
            let to_weak = to_c.downgrade();
            let busy_done = Rc::clone(&busy);

            ctx_c.spawn_bg(
                async move {
                    match tokio::process::Command::new("fedora-third-party")
                        .arg("list")
                        .output()
                        .await
                    {
                        Ok(o) => {
                            let combined = format!(
                                "{}{}",
                                String::from_utf8_lossy(&o.stdout),
                                String::from_utf8_lossy(&o.stderr)
                            );
                            let any_enabled = combined
                                .lines()
                                .any(|l| l.to_ascii_lowercase().contains("enabled"));
                            (
                                format!(
                                    "fedora-third-party list:\n{combined}\nTo enable curated Fedora Third-Party repos:\n  sudo fedora-third-party enable\n  sudo fedora-third-party refresh"
                                ),
                                Some(any_enabled),
                            )
                        }
                        Err(e) => (
                            format!(
                                "fedora-third-party CLI not found ({e}).\nInstall it on Fedora Workstation with:\n  sudo dnf5 install fedora-third-party\n  sudo fedora-third-party enable"
                            ),
                            None,
                        ),
                    }
                },
                move |(text, status_opt)| {
                    busy_done.set(false);
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(hb) = h264_weak.upgrade() {
                        hb.set_sensitive(h264_was_sensitive);
                    }
                    if let Some(p) = pill_weak.upgrade() {
                        p.remove_css_class("pill-muted");
                        p.remove_css_class("pill-safe");
                        p.remove_css_class("pill-warn");
                        match status_opt {
                            Some(true) => {
                                p.set_label("Configured");
                                p.add_css_class("pill-safe");
                            }
                            Some(false) => {
                                p.set_label("Available");
                                p.add_css_class("pill-warn");
                            }
                            None => {
                                p.set_label("Not Installed");
                                p.add_css_class("pill-muted");
                            }
                        }
                    }
                    if let Some(tb) = buf_weak.upgrade() {
                        tb.set_text(&text);
                    }
                    if let Some(to) = to_weak.upgrade() {
                        to.add_toast(plain_toast("Loaded fedora-third-party status"));
                    }
                },
            );
        });
    }

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    footer.append(&close_btn);
}

// ============================================================================
// Workflow 5: Blurry Electron App on Scaled Wayland Display
// ============================================================================

fn build_blurry_electron_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    app_id: String,
    display_name: String,
) {
    body.append(&jx_section_overline("WAYLAND DISPLAY SCALING"));

    let intro_text = if !app_id.trim().is_empty() && !display_name.trim().is_empty() {
        format!(
            "Electron and Chromium apps running over XWayland appear blurry under fractional scaling. Applying ELECTRON_OZONE_PLATFORM_HINT=auto with sockets=wayland;fallback-x11; enables crisp Wayland rendering for {display_name} while keeping X11 fallback so legacy builds do not crash."
        )
    } else {
        "Electron and Chromium apps running over XWayland appear blurry under fractional scaling. Select an installed Flatpak below to apply ELECTRON_OZONE_PLATFORM_HINT=auto with sockets=wayland;fallback-x11; for crisp Wayland rendering while keeping X11 fallback so legacy builds do not crash.".to_string()
    };

    body.append(
        &gtk4::Label::builder()
            .label(&intro_text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["body"])
            .build(),
    );

    let app_entry = plain_entry_row(
        "Flatpak Application ID",
        if app_id.is_empty() {
            None
        } else {
            Some(&app_id)
        },
    );

    let hardened_switch = plain_switch_row(
        "Hardened Wayland-Only (!x11)",
        Some(
            "Explicit opt-in: removes x11 and fallback-x11 sockets and sets ELECTRON_OZONE_PLATFORM_HINT=wayland. Legacy Electron apps may fail to start.",
        ),
        false,
    );

    let group = plain_pref_group(
        "Wayland Override Configuration",
        Some(
            "Writes atomically via FlatpakBackend::set_user_override to ~/.local/share/flatpak/overrides/<app-id>.",
        ),
    );
    switch_row_icon(&hardened_switch, "boreal-sandbox-symbolic");
    group.add(&app_entry);
    group.add(&hardened_switch);
    body.append(&group);

    // Load ALL installed Flatpaks off the main thread when no app ID was pre-filled (zero truncation!)
    if app_id.is_empty() {
        let picker_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .build();
        let spin_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        spin_row.append(&gtk4::Spinner::builder().spinning(true).build());
        spin_row.append(&gtk4::Label::new(Some("Scanning installed Flatpak apps…")));
        picker_box.append(&spin_row);
        body.append(&picker_box);

        let picker_weak = picker_box.downgrade();
        let entry_weak = app_entry.downgrade();
        let to_weak = toast_overlay.downgrade();

        ctx.spawn_bg(
            async move {
                FlatpakBackend::new()
                    .list_installed_refs(false)
                    .unwrap_or_default()
            },
            move |refs| {
                let (Some(pb), Some(entry)) = (picker_weak.upgrade(), entry_weak.upgrade()) else {
                    return;
                };
                while let Some(ch) = pb.first_child() {
                    pb.remove(&ch);
                }
                if refs.is_empty() {
                    pb.append(&jx_alert(
                        "info",
                        "boreal-info-symbolic",
                        "No Installed Flatpaks Found",
                        Some("Enter a Flatpak Application ID manually above to pre-configure its Wayland override."),
                    ));
                    return;
                }

                pb.append(&jx_section_overline(&format!(
                    "INSTALLED FLATPAKS ({} — CLICK TO SELECT)",
                    refs.len()
                )));
                let list = gtk4::ListBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .css_classes(["boxed-list"])
                    .build();
                for r in refs {
                    let row = plain_action_row(
                        &r.app_id,
                        Some(&format!("{} ({})", r.origin, r.scope.as_str())),
                    );
                    row_icon(&row, "boreal-package-symbolic");
                    row.set_activatable(true);
                    let entry_c = entry.clone();
                    let to_c = to_weak.clone();
                    let id = r.app_id.clone();
                    row.connect_activated(move |_| {
                        entry_c.set_text(&id);
                        if let Some(to) = to_c.upgrade() {
                            to.add_toast(plain_toast(&format!("Selected {id}")));
                        }
                    });
                    list.append(&row);
                }
                let list_scroll = gtk4::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .min_content_height(140)
                    .max_content_height(200)
                    .child(&list)
                    .build();
                pb.append(&list_scroll);
            },
        );
    }

    let preview_lbl = gtk4::Label::builder()
        .label("Override preview (Safe Default):\n  ELECTRON_OZONE_PLATFORM_HINT=auto\n  sockets=wayland;fallback-x11;")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["boreal-code", "jx-mono"])
        .build();
    body.append(&preview_lbl);

    {
        let prev = preview_lbl.clone();
        hardened_switch.connect_active_notify(move |sw| {
            if sw.is_active() {
                prev.set_label(
                    "Override preview (Hardened Wayland-Only):\n  ELECTRON_OZONE_PLATFORM_HINT=wayland\n  sockets=wayland;!x11;!fallback-x11;",
                );
            } else {
                prev.set_label(
                    "Override preview (Safe Default):\n  ELECTRON_OZONE_PLATFORM_HINT=auto\n  sockets=wayland;fallback-x11;",
                );
            }
        });
    }

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    let reset_btn = gtk4::Button::builder().label("Reset Overrides").build();
    {
        let entry_r = app_entry.clone();
        let to_r = toast_overlay.clone();
        reset_btn.connect_clicked(move |_| {
            let target = entry_r.text().trim().to_string();
            if target.is_empty() {
                to_r.add_toast(plain_toast("Enter a Flatpak App ID first."));
                return;
            }
            match FlatpakBackend::new().reset_user_overrides(&target) {
                Ok(_) => to_r.add_toast(plain_toast(&format!(
                    "Reset Flatpak overrides for {target}"
                ))),
                Err(e) => to_r.add_toast(plain_toast(&format!("Reset failed: {e}"))),
            }
        });
    }

    let apply_btn = gtk4::Button::builder()
        .label("Apply Wayland Scaling Fix")
        .css_classes(["suggested-action"])
        .build();
    {
        let ctx_a = Rc::clone(ctx);
        let entry_a = app_entry.clone();
        let hard_a = hardened_switch.clone();
        let to_a = toast_overlay.clone();
        apply_btn.connect_clicked(move |_| {
            let target = entry_a.text().trim().to_string();
            if target.is_empty() {
                to_a.add_toast(plain_toast("Enter or pick a Flatpak App ID first."));
                return;
            }
            let hardened = hard_a.is_active();
            let diff = build_electron_wayland_override_diff(hardened);
            match FlatpakBackend::new().set_user_override(&target, &diff) {
                Ok(_) => {
                    let mode = if hardened {
                        "Hardened Wayland-Only (!x11)"
                    } else {
                        "Wayland auto-hint (with X11 fallback)"
                    };
                    ctx_a.log_activity(format!("[fixit] Applied {mode} override to {target}"));
                    to_a.add_toast(plain_toast(&format!(
                        "Applied {mode} to {target} — relaunch app to take effect"
                    )));
                }
                Err(e) => to_a.add_toast(plain_toast(&format!("Override write failed: {e}"))),
            }
        });
    }

    footer.append(&close_btn);
    footer.append(&reset_btn);
    footer.append(&apply_btn);
}

// ============================================================================
// Workflow 6: Broken / 404 COPR Repo After Fedora Upgrade
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_broken_copr_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    body: &gtk4::Box,
    footer: &gtk4::Box,
    repo_ids: Vec<String>,
    error_detail: String,
    on_retry: Option<Rc<dyn Fn()>>,
) {
    body.append(&jx_section_overline("COPR REPOSITORY RECOVERY"));
    body.append(
        &gtk4::Label::builder()
            .label(&error_detail)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["body"])
            .build(),
    );

    let initial_repo = repo_ids.first().cloned().unwrap_or_default();
    let repo_entry = plain_entry_row(
        "Broken COPR Repo ID",
        if initial_repo.is_empty() {
            None
        } else {
            Some(&initial_repo)
        },
    );

    let group = plain_pref_group(
        "Enabled COPR Repositories",
        Some(
            "Disabling a stale COPR repository unblocks Fedora system updates immediately without removing installed packages.",
        ),
    );
    group.add(&repo_entry);

    if repo_ids.is_empty() {
        {
            let r = plain_action_row(
                "No enabled COPR repositories detected",
                Some("Enter a repository ID above if an external COPR repo is failing."),
            );
            row_icon(&r, "boreal-info-symbolic");
            group.add(&r);
        }
    } else {
        for repo_id in &repo_ids {
            let row = plain_action_row(repo_id, Some("Click to select for temporary disable"));
            row_icon(&row, "boreal-repo-symbolic");
            row.set_activatable(true);
            let entry_c = repo_entry.clone();
            let id_c = repo_id.clone();
            row.connect_activated(move |_| entry_c.set_text(&id_c));
            group.add(&row);
        }
    }
    body.append(&group);

    // Dynamic, selectable & copyable fallback CLI command
    let fallback_panel = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    fallback_panel.append(&jx_section_overline("FALLBACK CLI COMMAND"));
    let cmd_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    let format_fallback_cmd = |id: &str| {
        let target = if id.trim().is_empty() {
            "<copr-repo-id>"
        } else {
            id.trim()
        };
        format!("sudo dnf5 config-manager setopt {target}.enabled=0")
    };
    let initial_cmd = format_fallback_cmd(&initial_repo);
    let fallback_lbl = gtk4::Label::builder()
        .label(&initial_cmd)
        .tooltip_text(&initial_cmd)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .selectable(true)
        .css_classes(["boreal-code", "jx-mono"])
        .build();
    let copy_fallback_btn = gtk4::Button::builder()
        .label("Copy Command")
        .tooltip_text("Copy DNF5 repo-disable command to clipboard")
        .valign(gtk4::Align::Center)
        .build();
    {
        let lbl = fallback_lbl.clone();
        let to_c = toast_overlay.clone();
        copy_fallback_btn.connect_clicked(move |btn| {
            let text = lbl.text();
            btn.clipboard().set_text(&text);
            to_c.add_toast(plain_toast("Copied DNF5 disable command to clipboard"));
        });
    }
    {
        let lbl = fallback_lbl.clone();
        repo_entry.connect_changed(move |entry| {
            let cmd = format_fallback_cmd(&entry.text());
            lbl.set_label(&cmd);
            lbl.set_tooltip_text(Some(&cmd));
        });
    }
    cmd_row.append(&fallback_lbl);
    cmd_row.append(&copy_fallback_btn);
    fallback_panel.append(&cmd_row);
    body.append(&fallback_panel);

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    let disable_btn = gtk4::Button::builder()
        .label(if on_retry.is_some() {
            "Temporarily Disable Repo & Retry"
        } else {
            "Temporarily Disable Repo"
        })
        .css_classes(["suggested-action"])
        .build();
    {
        let ctx_d = Rc::clone(ctx);
        let dlg_d = dialog.clone();
        let to_d = toast_overlay.clone();
        let entry_d = repo_entry.clone();
        let status_d = status_lbl.clone();
        disable_btn.connect_clicked(move |btn| {
            let repo_id = entry_d.text().trim().to_string();
            if repo_id.is_empty() {
                let msg = "Enter a COPR repository ID to disable.";
                status_d.set_label(msg);
                to_d.add_toast(plain_toast(msg));
                return;
            }
            if !is_safe_repo_id(&repo_id) {
                let msg = "Invalid repository ID characters.";
                status_d.set_label(msg);
                to_d.add_toast(plain_toast(msg));
                return;
            }
            btn.set_sensitive(false);
            status_d.set_label(&format!("Disabling {repo_id} via sudo…"));

            let ctx_weak = Rc::downgrade(&ctx_d);
            let dlg_weak = dlg_d.downgrade();
            let to_weak = to_d.downgrade();
            let btn_weak = btn.downgrade();
            let status_weak = status_d.downgrade();
            let retry_cb = on_retry.clone();
            let repo_bg = repo_id.clone();
            let sudo = ctx_d.sudo();

            ctx_d.spawn_bg(
                async move {
                    let arg = format!("{repo_bg}.enabled=0");
                    sudo.run_capture("dnf5", &["config-manager", "setopt", &arg])
                        .await
                        .map(|_| format!("Disabled repo {repo_bg}"))
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok(msg) => {
                            if let Some(ctx) = ctx_weak.upgrade() {
                                ctx.log_activity(format!("[fixit] {msg}"));
                                if retry_cb.is_some() {
                                    ctx.toast(&msg);
                                } else if let Some(to) = to_weak.upgrade() {
                                    to.add_toast(plain_toast(&msg));
                                }
                            }
                            if let Some(cb) = retry_cb {
                                if let Some(d) = dlg_weak.upgrade() {
                                    d.close();
                                }
                                cb();
                            } else if let Some(lbl) = status_weak.upgrade() {
                                lbl.set_label(&format!(
                                    "{msg}. You can now retry updates cleanly."
                                ));
                            }
                        }
                        Err(err) => {
                            if let Some(lbl) = status_weak.upgrade() {
                                lbl.set_label(&format!(
                                    "{err} — use the copyable fallback CLI command above."
                                ));
                            }
                            if let Some(to) = to_weak.upgrade() {
                                to.add_toast(plain_toast(&format!(
                                    "Could not disable repo: {err}"
                                )));
                            }
                        }
                    }
                },
            );
        });
    }

    footer.append(&close_btn);
    footer.append(&disable_btn);
}

// ============================================================================
// Pure Parsing & System Probe Helpers
// ============================================================================

fn is_safe_repo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

fn extract_copr_repo_ids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in text.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ',' | '(' | ')'))
    {
        let clean = tok.trim_matches(|c: char| matches!(c, '.' | ':' | ';'));
        if clean.to_ascii_lowercase().starts_with("copr:")
            && is_safe_repo_id(clean)
            && !out.contains(&clean.to_string())
        {
            out.push(clean.to_string());
        }
    }
    if out.is_empty() {
        out = Dnf5Backend::scan_repo_files()
            .into_iter()
            .filter(|r| r.enabled && r.id.to_ascii_lowercase().contains("copr"))
            .map(|r| r.id)
            .collect();
    }
    out
}

fn extract_key_hint(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| !c.is_ascii_hexdigit());
        if (trimmed.len() == 8 || trimmed.len() == 16)
            && trimmed.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(trimmed.to_ascii_uppercase());
        }
    }
    None
}

fn extract_fingerprint_hint(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| !c.is_ascii_hexdigit());
        if trimmed.len() == 40 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(trimmed.to_ascii_uppercase());
        }
    }
    None
}

fn extract_url_hint(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|tok| {
            tok.starts_with("https://") || tok.starts_with("http://") || tok.starts_with("file://")
        })
        .map(|s| {
            s.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ')'))
                .to_string()
        })
}

async fn list_installed_kernels() -> Vec<String> {
    match tokio::process::Command::new("rpm")
        .args(["-q", "kernel-core"])
        .output()
        .await
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

async fn read_df_free_line(mount_point: &str) -> Option<String> {
    let target = if PathBuf::from(mount_point).exists() {
        mount_point
    } else {
        "/"
    };
    let out = tokio::process::Command::new("df")
        .args(["-h", "--output=target,avail,size,pcent", target])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().nth(1).map(|l| l.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electron_wayland_safe_default_preserves_x11_fallback() {
        let safe = build_electron_wayland_override_diff(false);
        assert_eq!(
            safe.env_set
                .get("ELECTRON_OZONE_PLATFORM_HINT")
                .map(String::as_str),
            Some("auto")
        );
        assert!(safe.sockets_add.contains(&"wayland".to_string()));
        assert!(safe.sockets_add.contains(&"fallback-x11".to_string()));
        assert!(safe.sockets_remove.is_empty());
    }

    #[test]
    fn electron_wayland_hardened_opt_in_strips_x11() {
        let hardened = build_electron_wayland_override_diff(true);
        assert_eq!(
            hardened
                .env_set
                .get("ELECTRON_OZONE_PLATFORM_HINT")
                .map(String::as_str),
            Some("wayland")
        );
        assert_eq!(hardened.sockets_add, vec!["wayland".to_string()]);
        assert!(hardened.sockets_remove.contains(&"x11".to_string()));
        assert!(
            hardened
                .sockets_remove
                .contains(&"fallback-x11".to_string())
        );
    }

    #[test]
    fn error_classifier_maps_all_six_recovery_workflows() {
        assert!(matches!(
            classify_error_to_fixit("Problem: cannot install both foo-1 and bar-2", Some("foo")),
            Some(FixItScenario::DnfConflict { .. })
        ));
        assert!(matches!(
            classify_error_to_fixit("Installing kernel needs more space on /boot", None),
            Some(FixItScenario::LowDiskSpace { ref mount_point, .. }) if mount_point == "/boot"
        ));
        assert!(matches!(
            classify_error_to_fixit("GPG check FAILED: NOKEY public key not installed", None),
            Some(FixItScenario::UntrustedGpgKey { .. })
        ));
        assert!(matches!(
            classify_error_to_fixit("Missing openh264 codec for H264 stream", None),
            Some(FixItScenario::MediaCodecsAndThirdParty { .. })
        ));
        assert!(matches!(
            classify_error_to_fixit("Blurry Electron window on XWayland scaling", Some("com.example.App")),
            Some(FixItScenario::BlurryElectronWayland { ref app_id, .. }) if app_id == "com.example.App"
        ));
        assert!(matches!(
            classify_error_to_fixit(
                "Failed to download metadata for repo 'copr:copr.fedorainfracloud.org:foo:bar': Status code: 404",
                None
            ),
            Some(FixItScenario::BrokenCoprRepo { ref repo_ids, .. })
                if repo_ids.iter().any(|r| r == "copr:copr.fedorainfracloud.org:foo:bar")
        ));
    }

    #[test]
    fn formats_gpg_fingerprints_into_four_char_blocks() {
        let formatted = format_gpg_fingerprint("1234567890abcdef1234567890abcdef12345678");
        assert_eq!(
            formatted,
            "1234 5678 90AB CDEF 1234 5678 90AB CDEF 1234 5678"
        );
    }

    #[test]
    fn detects_gpg_preview_placeholders() {
        let zeros = GpgKeyImportRequest {
            session_path: String::new(),
            key_id: "FEDORA-RPM-GPG".to_string(),
            user_ids: Vec::new(),
            key_fingerprint: "0000000000000000000000000000000000000000".to_string(),
            key_url: "file:///usr/share/pki/rpm-gpg/".to_string(),
            timestamp: 0,
        };
        assert!(is_gpg_preview_placeholder(&zeros));

        let real = GpgKeyImportRequest {
            session_path: "/org/rpm/dnf/v0/session/1".to_string(),
            key_id: "12345678".to_string(),
            user_ids: vec!["Fedora (43) <fedora@fedoraproject.org>".to_string()],
            key_fingerprint: "1234567890abcdef1234567890abcdef12345678".to_string(),
            key_url: "file:///usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-43".to_string(),
            timestamp: 1_700_000_000,
        };
        assert!(!is_gpg_preview_placeholder(&real));
    }

    fn sample_scenario() -> FixItScenario {
        FixItScenario::DnfConflict {
            targets: Vec::new(),
            summary: String::new(),
            problems: Vec::new(),
        }
    }

    #[test]
    fn unsupported_host_hides_fedora_only_workflows() {
        let mode = HostMode::Unsupported;
        let fedora_only = [
            sample_scenario(),
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
            FixItScenario::BrokenCoprRepo {
                repo_ids: Vec::new(),
                error_detail: String::new(),
            },
        ];
        for workflow in &fedora_only {
            assert!(
                !workflow_available_on_host(mode, workflow),
                "Fedora-only workflow must be hidden on non-Fedora hosts"
            );
        }
        assert!(!show_media_codecs_on_host(mode));

        let generic = [
            FixItScenario::LowDiskSpace {
                mount_point: "/var".to_string(),
                detail: String::new(),
            },
            FixItScenario::UntrustedGpgKey {
                request: GpgKeyImportRequest {
                    session_path: String::new(),
                    key_id: "No Pending Key".to_string(),
                    user_ids: Vec::new(),
                    key_fingerprint: String::new(),
                    key_url: String::new(),
                    timestamp: 0,
                },
            },
            FixItScenario::BlurryElectronWayland {
                app_id: String::new(),
                display_name: String::new(),
            },
        ];
        for workflow in &generic {
            assert!(
                workflow_available_on_host(mode, workflow),
                "Generic Flatpak/Wayland/disk/GPG workflows stay available on non-Fedora hosts"
            );
        }
    }

    #[test]
    fn fedora_family_hosts_keep_all_fixit_workflows() {
        let workflows = [
            sample_scenario(),
            FixItScenario::LowDiskSpace {
                mount_point: "/boot".to_string(),
                detail: String::new(),
            },
            FixItScenario::UntrustedGpgKey {
                request: GpgKeyImportRequest {
                    session_path: String::new(),
                    key_id: "No Pending Key".to_string(),
                    user_ids: Vec::new(),
                    key_fingerprint: String::new(),
                    key_url: String::new(),
                    timestamp: 0,
                },
            },
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
            FixItScenario::BlurryElectronWayland {
                app_id: String::new(),
                display_name: String::new(),
            },
            FixItScenario::BrokenCoprRepo {
                repo_ids: Vec::new(),
                error_detail: String::new(),
            },
        ];
        for mode in [
            HostMode::MutableFedora,
            HostMode::AtomicRpmOstree,
            HostMode::AtomicBootc,
            HostMode::UniversalBlue,
        ] {
            for workflow in &workflows {
                assert!(
                    workflow_available_on_host(mode, workflow),
                    "{mode:?} must keep Fix-It workflow available"
                );
            }
            assert!(show_media_codecs_on_host(mode));
        }
    }

    #[test]
    fn fedora_only_unavailable_message_offers_no_commands() {
        for scenario in [
            sample_scenario(),
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
            FixItScenario::BrokenCoprRepo {
                repo_ids: Vec::new(),
                error_detail: String::new(),
            },
        ] {
            let msg = fedora_only_unavailable_message(&scenario);
            assert!(msg.to_ascii_lowercase().contains("fedora"));
            assert!(!msg.contains("sudo "));
            assert!(!msg.contains("dnf5 config-manager"));
            assert!(!msg.contains("fedora-third-party enable"));
        }
    }

    #[test]
    fn fixit_module_is_strictly_fedora_legal_compliant() {
        let full = include_str!("fixit.rs");
        let prod_src = full
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(full)
            .to_ascii_lowercase();
        let forbidden_repo = concat!("rpm", "fusion");
        assert!(!prod_src.contains(forbidden_repo));
        assert!(!prod_src.contains("ffmpeg-free-swap"));
        assert!(prod_src.contains("fedora-cisco-openh264"));
        assert!(prod_src.contains("fedora-third-party"));
    }
}
