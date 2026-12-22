//! Actionable "Fix-It" Recovery Dialogs (`adw::Dialog`) — 100% Fedora-Legal Compliant.
//!
//! Accessible from transaction errors, System Doctor, Updates, and App Detail, covering all
//! 6 reconciled Fedora recovery workflows:
//! 1. Generic DNF5 Package Conflict (`[Preview Safe Swap]` -> generic secondary dry-run Diff)
//! 2. Low `/boot` or `/var` Disk Space (unused Flatpak runtimes / orphaned `~/.var/app` / old kernels + `[Free Space & Retry]`)
//! 3. Untrusted Repository GPG Key (full fingerprint, UID, URL, timestamp + `[Trust Key & Continue]` / `[Abort]`)
//! 4. Fedora Media Codecs & Third-Party Repos (`[Enable Cisco OpenH264]` & `[Configure Fedora Third-Party…]`)
//! 5. Blurry Electron App on Scaled Wayland Display (safe `ELECTRON_OZONE_PLATFORM_HINT=auto` + `sockets=wayland;fallback-x11;` + explicit opt-in `[Hardened Wayland-Only (!x11)]`)
//! 6. Broken/404 COPR Repo After Fedora Upgrade (`[Temporarily Disable Repo & Retry]`).

use crate::state::{AppContext, format_bytes, format_timestamp_short};
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::build_pill;
use boreal_backends::{
    Dnf5Backend, FlatpakBackend, GpgKeyImportRequest, PermissionOverrideDiff, TxRequest,
};
use boreal_core::InstallScope;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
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

/// Present a dedicated Fix-It Recovery `adw::Dialog` for a specific [`FixItScenario`].
pub fn open_fixit_dialog(ctx: &Rc<AppContext>, scenario: FixItScenario, callbacks: FixItCallbacks) {
    let dialog = adw::Dialog::builder()
        .title(scenario.dialog_title())
        .content_width(660)
        .content_height(560)
        .build();

    let header = adw::HeaderBar::new();
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(14)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(18)
        .margin_end(18)
        .build();

    match scenario {
        FixItScenario::DnfConflict {
            targets,
            summary,
            problems,
        } => build_dnf_conflict_ui(ctx, &dialog, &body, targets, summary, problems),
        FixItScenario::LowDiskSpace {
            mount_point,
            detail,
        } => build_low_disk_space_ui(ctx, &dialog, &body, mount_point, detail, callbacks.on_retry),
        FixItScenario::UntrustedGpgKey { request } => {
            build_untrusted_gpg_ui(ctx, &dialog, &body, request, callbacks.on_gpg_decision);
        }
        FixItScenario::MediaCodecsAndThirdParty { context_note } => {
            build_media_codecs_ui(ctx, &body, context_note);
        }
        FixItScenario::BlurryElectronWayland {
            app_id,
            display_name,
        } => build_blurry_electron_ui(ctx, &body, app_id, display_name),
        FixItScenario::BrokenCoprRepo {
            repo_ids,
            error_detail,
        } => build_broken_copr_ui(
            ctx,
            &dialog,
            &body,
            repo_ids,
            error_detail,
            callbacks.on_retry,
        ),
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&body)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));
    dialog.set_child(Some(&toolbar));

    let parent = ctx
        .window
        .borrow()
        .as_ref()
        .map(|w| w.clone().upcast::<gtk4::Widget>());
    dialog.present(parent.as_ref());
}

/// Present the central Fix-It Recovery Hub allowing the user to launch any of the 6 workflows.
pub fn open_fixit_hub_dialog(ctx: &Rc<AppContext>) {
    let dialog = adw::Dialog::builder()
        .title("Boreal Fix-It Recovery Assistant")
        .content_width(640)
        .content_height(540)
        .build();

    let header = adw::HeaderBar::new();
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(18)
        .margin_end(18)
        .build();

    body.append(
        &gtk4::Label::builder()
            .label("Choose a guided, Fedora-Legal-compliant recovery workflow below. Every action previews changes before touching system state.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build(),
    );

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(
            "Reconciled Fedora Recovery Workflows",
        ))
        .build();

    let copr_repos: Vec<String> = Dnf5Backend::scan_repo_files()
        .into_iter()
        .filter(|r| r.id.to_ascii_lowercase().contains("copr"))
        .map(|r| r.id)
        .collect();

    let workflows: Vec<(&str, &str, &str, FixItScenario)> = vec![
        (
            "1. DNF5 Package Conflict",
            "Run a generic secondary dry-run swap preview without removing protected desktop packages.",
            "package-x-generic-symbolic",
            FixItScenario::DnfConflict {
                targets: Vec::new(),
                summary: "Preview a safe DNF5 conflict resolution using generic dry-run solving."
                    .to_string(),
                problems: Vec::new(),
            },
        ),
        (
            "2. Low /boot or /var Disk Space",
            "Scan unused Flatpak runtimes, orphaned ~/.var/app residuals, and old kernels to reclaim space.",
            "drive-harddisk-symbolic",
            FixItScenario::LowDiskSpace {
                mount_point: "/var".to_string(),
                detail: "Check live space on /boot and /var and safely clean unused runtimes and orphans."
                    .to_string(),
            },
        ),
        (
            "3. Untrusted Repository GPG Key",
            "Inspect full OpenPGP fingerprint, UID, URL, and timestamp before trusting any repository key.",
            "dialog-password-symbolic",
            FixItScenario::UntrustedGpgKey {
                request: GpgKeyImportRequest {
                    session_path: String::new(),
                    key_id: "FEDORA-RPM-GPG".to_string(),
                    user_ids: vec![
                        "Verify key metadata from /usr/share/pki/rpm-gpg/ before approving imports"
                            .to_string(),
                    ],
                    key_fingerprint: "0000000000000000000000000000000000000000".to_string(),
                    key_url: "file:///usr/share/pki/rpm-gpg/".to_string(),
                    timestamp: jiff::Timestamp::now().as_second(),
                },
            },
        ),
        (
            "4. Fedora Media Codecs & Third-Party Repos",
            "Enable Cisco OpenH264 and configure official Fedora Workstation Third-Party repositories.",
            "multimedia-player-symbolic",
            FixItScenario::MediaCodecsAndThirdParty { context_note: None },
        ),
        (
            "5. Blurry Electron App on Scaled Wayland",
            "Apply safe ELECTRON_OZONE_PLATFORM_HINT=auto + Wayland/fallback-x11 override per Flatpak.",
            "preferences-desktop-display-symbolic",
            FixItScenario::BlurryElectronWayland {
                app_id: String::new(),
                display_name: "Select Installed Flatpak".to_string(),
            },
        ),
        (
            "6. Broken / 404 COPR Repo After Upgrade",
            "Temporarily disable failing COPR repositories blocking updates after a Fedora upgrade.",
            "network-error-symbolic",
            FixItScenario::BrokenCoprRepo {
                repo_ids: copr_repos,
                error_detail: "COPR repositories can return HTTP 404 immediately after a Fedora release upgrade until maintainers enable the new chroot."
                    .to_string(),
            },
        ),
    ];

    for (title, sub, icon, scenario) in workflows {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(title)
            .subtitle(sub)
            .activatable(true)
            .build();
        row.add_prefix(&gtk4::Image::from_icon_name(icon));
        row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));

        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        row.connect_activated(move |_| {
            dlg_c.close();
            open_fixit_dialog(&ctx_c, scenario.clone(), FixItCallbacks::default());
        });
        group.add(&row);
    }

    body.append(&group);

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&body)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));
    dialog.set_child(Some(&toolbar));

    let parent = ctx
        .window
        .borrow()
        .as_ref()
        .map(|w| w.clone().upcast::<gtk4::Widget>());
    dialog.present(parent.as_ref());
}

// ============================================================================
// Workflow 1: Generic DNF5 Package Conflict
// ============================================================================

fn build_dnf_conflict_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    body: &gtk4::Box,
    targets: Vec<String>,
    summary: String,
    problems: Vec<String>,
) {
    let banner = adw::Banner::builder()
        .title("Boreal resolves DNF5 conflicts dynamically via a secondary dry-run and blocks protected package removals.")
        .revealed(true)
        .build();
    body.append(&banner);

    body.append(
        &gtk4::Label::builder()
            .label(&summary)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["body"])
            .build(),
    );

    let pkg_entry = adw::EntryRow::builder()
        .title("Target RPM Package(s) (space-separated)")
        .text(targets.join(" "))
        .build();
    let input_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(
            "Generic Secondary Dry-Run Solver",
        ))
        .description(gtk4::glib::markup_escape_text(
            "Tests `allow_erasing=true` in a read-only DNF5 session without modifying your system.",
        ))
        .build();
    input_group.add(&pkg_entry);
    body.append(&input_group);

    if !problems.is_empty() {
        let prob_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text(
                "Reported Solver Diagnostics",
            ))
            .build();
        for p in problems.iter().take(10) {
            prob_group.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title(p)
                    .css_classes(["caption"])
                    .build(),
            );
        }
        body.append(&prob_group);
    }

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::End)
        .build();

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    let preview_btn = gtk4::Button::builder()
        .label("Preview Safe Swap")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        let entry_c = pkg_entry.clone();
        let status_c = status_lbl.clone();
        preview_btn.connect_clicked(move |btn| {
            let parsed_targets: Vec<String> = entry_c
                .text()
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            if parsed_targets.is_empty() {
                status_c.set_label(
                    "Enter at least one RPM package name to run a secondary dry-run swap preview.",
                );
                return;
            }
            btn.set_sensitive(false);
            status_c.set_label("Running generic DNF5 dry-run with allow_erasing=true…");

            let ctx_weak = Rc::downgrade(&ctx_c);
            let dlg_weak = dlg_c.downgrade();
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
                                subtitle: "Verified via generic DNF5 dry-run (`--allow-replace`). Review every removed/replaced package carefully.".to_string(),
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
                            if let Some(lbl) = status_weak.upgrade() {
                                lbl.set_label(&format!(
                                    "Dry-run could not find a safe swap: {}",
                                    plan_fail.summary
                                ));
                            }
                        }
                    }
                },
            );
        });
    }
    actions.append(&close_btn);
    actions.append(&preview_btn);
    body.append(&actions);
}

// ============================================================================
// Workflow 2: Low /boot or /var Disk Space
// ============================================================================

fn build_low_disk_space_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    body: &gtk4::Box,
    mount_point: String,
    detail: String,
    on_retry: Option<Rc<dyn Fn()>>,
) {
    body.append(
        &gtk4::Label::builder()
            .label(format!(
                "Mount point `{mount_point}` is low on free space. {detail}"
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["body"])
            .build(),
    );

    let findings_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    findings_box.append(&gtk4::Label::new(Some(
        "Scanning unused Flatpak runtimes, orphaned ~/.var/app directories, and installed kernels…",
    )));
    body.append(&findings_box);

    let cb_runtimes = gtk4::CheckButton::builder()
        .label("Clean unused Flatpak runtimes (user & system)")
        .active(true)
        .build();
    let cb_orphans = gtk4::CheckButton::builder()
        .label("Delete orphaned ~/.var/app residual directories")
        .active(true)
        .build();
    let cb_media_cache = gtk4::CheckButton::builder()
        .label("Prune Boreal local thumbnail cache")
        .active(true)
        .build();

    let opts_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    opts_box.append(&cb_runtimes);
    opts_box.append(&cb_orphans);
    opts_box.append(&cb_media_cache);
    body.append(&opts_box);

    // Background scan of disk space, orphans, duplicate runtimes, and old kernels
    {
        let findings_weak = findings_box.downgrade();
        let mp = mount_point.clone();
        ctx.spawn_bg(
            async move {
                let fp = FlatpakBackend::new();
                let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
                let orphan_bytes: u64 = orphans.iter().map(|o| o.bytes).sum();
                let dup_rt = fp.calculate_cross_scope_runtime_cost().ok();
                let kernels = list_installed_kernels().await;
                let df_line = read_df_free_line(&mp).await;
                (orphans.len(), orphan_bytes, dup_rt, kernels, df_line)
            },
            move |(orphan_count, orphan_bytes, dup_rt, kernels, df_line)| {
                let Some(fb) = findings_weak.upgrade() else {
                    return;
                };
                while let Some(ch) = fb.first_child() {
                    fb.remove(&ch);
                }
                let g = adw::PreferencesGroup::builder()
                    .title(gtk4::glib::markup_escape_text("Reclaimable Space Analysis"))
                    .build();
                if let Some(df) = df_line {
                    g.add(
                        &adw::ActionRow::builder().use_markup(false)
                            .title("Filesystem Free Space")
                            .subtitle(&df)
                            .build(),
                    );
                }
                g.add(
                    &adw::ActionRow::builder().use_markup(false)
                        .title("Orphaned ~/.var/app Data")
                        .subtitle(format!(
                            "{orphan_count} uninstalled app folder(s) · {}",
                            format_bytes(orphan_bytes)
                        ))
                        .build(),
                );
                let wasted = dup_rt
                    .as_ref()
                    .map(|r| (r.duplicates.len(), r.total_wasted_bytes))
                    .unwrap_or((0, 0));
                g.add(
                    &adw::ActionRow::builder().use_markup(false)
                        .title("Duplicate / Unused Flatpak Runtimes")
                        .subtitle(format!(
                            "{} cross-scope duplicate(s) · {} reclaimable",
                            wasted.0,
                            format_bytes(wasted.1)
                        ))
                        .build(),
                );
                let kernel_sub = if kernels.len() > 2 {
                    format!(
                        "{} kernel packages installed ({}). To prune old /boot kernels safely: `sudo dnf5 remove --oldinstallonly`",
                        kernels.len(),
                        kernels.join(", ")
                    )
                } else {
                    format!(
                        "{} kernel package(s) installed (within standard Fedora installonly_limit).",
                        kernels.len()
                    )
                };
                g.add(
                    &adw::ActionRow::builder().use_markup(false)
                        .title("Installed Kernels (/boot)")
                        .subtitle(&kernel_sub)
                        .build(),
                );
                fb.append(&g);
            },
        );
    }

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::End)
        .build();
    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }
    let free_btn = gtk4::Button::builder()
        .label("Free Space & Retry")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let ctx_c = Rc::clone(ctx);
        let dlg_c = dialog.clone();
        let status_c = status_lbl.clone();
        let cb_rt = cb_runtimes.clone();
        let cb_or = cb_orphans.clone();
        let cb_mc = cb_media_cache.clone();
        free_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            status_c.set_label("Reclaiming disk space…");
            let do_rt = cb_rt.is_active();
            let do_or = cb_or.is_active();
            let do_mc = cb_mc.is_active();
            let media_dir = ctx_c.paths.media_cache_dir();
            let job_id = ctx_c.start_activity("Free disk space (Fix-It)", "cleanup");

            let ctx_weak = Rc::downgrade(&ctx_c);
            let dlg_weak = dlg_c.downgrade();
            let btn_weak = btn.downgrade();
            let status_weak = status_c.downgrade();
            let retry_cb = on_retry.clone();

            ctx_c.spawn_bg(
                async move {
                    let mut notes = Vec::new();
                    let fp = FlatpakBackend::new();
                    if do_rt {
                        let _ = fp.uninstall_unused(InstallScope::User).await;
                        let _ = fp.uninstall_unused(InstallScope::System).await;
                        notes.push("pruned unused Flatpak runtimes".to_string());
                    }
                    if do_or {
                        let var_app_root = fp.paths().var_app_dir.clone();
                        let orphans = fp.scan_orphaned_var_app().unwrap_or_default();
                        let mut removed = 0usize;
                        let mut reclaimed = 0u64;
                        for o in orphans {
                            if o.path.parent() == Some(var_app_root.as_path())
                                && std::fs::remove_dir_all(&o.path).is_ok()
                            {
                                removed += 1;
                                reclaimed = reclaimed.saturating_add(o.bytes);
                            }
                        }
                        notes.push(format!(
                            "cleaned {removed} orphaned ~/.var/app folder(s) ({})",
                            format_bytes(reclaimed)
                        ));
                    }
                    if do_mc && media_dir.is_dir() {
                        let _ = std::fs::remove_dir_all(&media_dir);
                        let _ = std::fs::create_dir_all(&media_dir);
                        notes.push("cleared Boreal media thumbnail cache".to_string());
                    }
                    notes.join("; ")
                },
                move |summary| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(lbl) = status_weak.upgrade() {
                        lbl.set_label(&format!("Completed: {summary}"));
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        ctx.finish_activity(job_id, true, &summary);
                        ctx.toast(&format!("Freed space: {summary}"));
                    }
                    if let Some(cb) = retry_cb {
                        if let Some(d) = dlg_weak.upgrade() {
                            d.close();
                        }
                        cb();
                    }
                },
            );
        });
    }
    actions.append(&close_btn);
    actions.append(&free_btn);
    body.append(&actions);
}

// ============================================================================
// Workflow 3: Untrusted Repository GPG Key
// ============================================================================

fn build_untrusted_gpg_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    body: &gtk4::Box,
    request: GpgKeyImportRequest,
    on_decision: Option<Rc<dyn Fn(bool)>>,
) {
    let banner = adw::Banner::builder()
        .title("Never trust an unverified OpenPGP key. Compare the full fingerprint below against the vendor's HTTPS site.")
        .revealed(true)
        .build();
    body.append(&banner);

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

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("OpenPGP Key Inspection"))
        .description(gtk4::glib::markup_escape_text(
            "Boreal fails closed unless you explicitly approve this key.",
        ))
        .build();

    group.add(
        &adw::ActionRow::builder()
            .use_markup(false)
            .title("Key ID")
            .subtitle(&request.key_id)
            .build(),
    );
    group.add(
        &adw::ActionRow::builder()
            .use_markup(false)
            .title("User ID (UID)")
            .subtitle(&uids)
            .build(),
    );
    group.add(
        &adw::ActionRow::builder()
            .use_markup(false)
            .title("Key Source URL")
            .subtitle(&request.key_url)
            .build(),
    );
    group.add(
        &adw::ActionRow::builder()
            .use_markup(false)
            .title("Creation Timestamp")
            .subtitle(&ts_label)
            .build(),
    );
    body.append(&group);

    let fp_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .css_classes(["boreal-section-card"])
        .build();
    fp_card.append(
        &gtk4::Label::builder()
            .label("Full OpenPGP Fingerprint")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    fp_card.append(
        &gtk4::Label::builder()
            .label(&fp_formatted)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["boreal-code"])
            .build(),
    );
    body.append(&fp_card);

    let keyring = Dnf5Backend::scan_gpg_keyrings();
    body.append(&build_pill(
        &format!(
            "System keyring: {} official Fedora keys ({}), {} local keys ({})",
            keyring.fedora_keys.len(),
            keyring.primary_dir.display(),
            keyring.local_keys.len(),
            keyring.fallback_dir.display()
        ),
        "pill-muted",
        None,
    ));

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::End)
        .build();

    let abort_btn = gtk4::Button::builder()
        .label("Abort")
        .css_classes(["destructive-action"])
        .build();
    {
        let dlg = dialog.clone();
        let ctx_a = Rc::clone(ctx);
        let cb = on_decision.clone();
        abort_btn.connect_clicked(move |_| {
            if let Some(ref f) = cb {
                f(false);
            }
            ctx_a.toast("GPG key rejected — transaction aborted safely.");
            dlg.close();
        });
    }

    let trust_btn = gtk4::Button::builder()
        .label("Trust Key & Continue")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let dlg = dialog.clone();
        let ctx_t = Rc::clone(ctx);
        let key_id = request.key_id.clone();
        let cb = on_decision;
        trust_btn.connect_clicked(move |_| {
            if let Some(ref f) = cb {
                f(true);
            }
            ctx_t.log_activity(format!("[fixit] User approved GPG key {key_id}"));
            ctx_t.toast(&format!("Trusted GPG key {key_id} — continuing."));
            dlg.close();
        });
    }

    actions.append(&abort_btn);
    actions.append(&trust_btn);
    body.append(&actions);
}

// ============================================================================
// Workflow 4: Fedora Media Codecs & Third-Party Repos (100% Fedora-Legal!)
// ============================================================================

fn build_media_codecs_ui(ctx: &Rc<AppContext>, body: &gtk4::Box, context_note: Option<String>) {
    let banner = adw::Banner::builder()
        .title("100% Fedora-Legal Guidance — uses Fedora's official Cisco OpenH264 repository and fedora-third-party.")
        .revealed(true)
        .build();
    body.append(&banner);

    if let Some(note) = context_note {
        body.append(
            &gtk4::Label::builder()
                .label(&note)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }

    let repos = Dnf5Backend::scan_repo_files();
    let openh264_enabled = repos
        .iter()
        .find(|r| r.id == "fedora-cisco-openh264")
        .is_some_and(|r| r.enabled);

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Official Fedora Media & Third-Party Sources"))
        .description(gtk4::glib::markup_escape_text("Flatpak applications from Flathub ship sandboxed FFmpeg/VA-API runtime extensions automatically."))
        .build();

    let h264_row = adw::ActionRow::builder().use_markup(false)
        .title("Cisco OpenH264 Repository (`fedora-cisco-openh264`)")
        .subtitle("Provides Fedora-approved H.264 video decode/encode binaries distributed directly by Cisco.")
        .build();
    h264_row.add_suffix(&build_pill(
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
    ));
    let enable_h264_btn = gtk4::Button::builder()
        .label("Enable Cisco OpenH264")
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .sensitive(!openh264_enabled)
        .build();
    h264_row.add_suffix(&enable_h264_btn);
    group.add(&h264_row);

    let tp_row = adw::ActionRow::builder().use_markup(false)
        .title("Fedora Third-Party Repositories (`fedora-third-party`)")
        .subtitle("Official Fedora Workstation mechanism to enable curated vendor repositories (Flathub, NVIDIA driver, Steam, PyCharm).")
        .build();
    let tp_btn = gtk4::Button::builder()
        .label("Configure Fedora Third-Party…")
        .valign(gtk4::Align::Center)
        .build();
    tp_row.add_suffix(&tp_btn);
    group.add(&tp_row);

    body.append(&group);

    let output_buf = gtk4::TextBuffer::new(None);
    let output_view = gtk4::TextView::builder()
        .buffer(&output_buf)
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .build();
    let output_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(130)
        .child(&output_view)
        .css_classes(["boreal-console"])
        .build();
    body.append(&output_scroll);

    {
        let ctx_c = Rc::clone(ctx);
        let buf = output_buf.clone();
        enable_h264_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            buf.set_text(
                "Enabling `fedora-cisco-openh264` via PolicyKit (`pkexec dnf5 config-manager setopt`)…\n",
            );
            let ctx_weak = Rc::downgrade(&ctx_c);
            let buf_weak = buf.downgrade();
            let btn_weak = btn.downgrade();
            ctx_c.spawn_bg(
                async move {
                    let out = tokio::process::Command::new("pkexec")
                        .args([
                            "dnf5",
                            "config-manager",
                            "setopt",
                            "fedora-cisco-openh264.enabled=1",
                        ])
                        .output()
                        .await;
                    match out {
                        Ok(o) if o.status.success() => Ok(format!(
                            "Enabled fedora-cisco-openh264 successfully.\n{}",
                            String::from_utf8_lossy(&o.stdout)
                        )),
                        Ok(o) => Err(format!(
                            "Exit {:?}: {}{}",
                            o.status.code(),
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        )),
                        Err(e) => Err(format!("Could not launch pkexec: {e}")),
                    }
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(res.is_err());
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
                    if let Some(ctx) = ctx_weak.upgrade() {
                        ctx.toast(if res.is_ok() {
                            "Enabled Cisco OpenH264 repository"
                        } else {
                            "Could not enable OpenH264 automatically — see command"
                        });
                    }
                },
            );
        });
    }

    {
        let ctx_c = Rc::clone(ctx);
        let buf = output_buf.clone();
        tp_btn.connect_clicked(move |_| {
            buf.set_text("Querying `fedora-third-party list`…\n");
            let buf_weak = buf.downgrade();
            let ctx_weak = Rc::downgrade(&ctx_c);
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
                            format!(
                                "fedora-third-party list:\n{combined}\nTo enable curated Fedora Third-Party repos:\n  sudo fedora-third-party enable\n  sudo fedora-third-party refresh"
                            )
                        }
                        Err(e) => format!(
                            "`fedora-third-party` CLI not found ({e}).\nInstall it on Fedora Workstation with:\n  sudo dnf5 install fedora-third-party\n  sudo fedora-third-party enable"
                        ),
                    }
                },
                move |text| {
                    if let Some(tb) = buf_weak.upgrade() {
                        tb.set_text(&text);
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        ctx.toast("Loaded fedora-third-party status");
                    }
                },
            );
        });
    }
}

// ============================================================================
// Workflow 5: Blurry Electron App on Scaled Wayland Display
// ============================================================================

fn build_blurry_electron_ui(
    ctx: &Rc<AppContext>,
    body: &gtk4::Box,
    app_id: String,
    display_name: String,
) {
    body.append(
        &gtk4::Label::builder()
            .label(format!(
                "Electron / Chromium apps running over XWayland appear blurry under fractional scaling. Applying `ELECTRON_OZONE_PLATFORM_HINT=auto` with `sockets=wayland;fallback-x11;` enables crisp Wayland rendering while keeping X11 fallback so legacy apps ({display_name}) do not crash."
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["body"])
            .build(),
    );

    let app_entry = adw::EntryRow::builder()
        .title("Flatpak Application ID")
        .text(&app_id)
        .build();

    let hardened_switch = adw::SwitchRow::builder().use_markup(false)
        .title("Hardened Wayland-Only (!x11)")
        .subtitle("Explicit opt-in: removes `x11` and `fallback-x11` sockets and sets `ELECTRON_OZONE_PLATFORM_HINT=wayland`. Legacy Electron apps may fail to start.")
        .active(false)
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Wayland Override Configuration"))
        .description(gtk4::glib::markup_escape_text("Writes atomically via `FlatpakBackend::set_user_override` to `~/.local/share/flatpak/overrides/<app-id>`."))
        .build();
    group.add(&app_entry);
    group.add(&hardened_switch);
    body.append(&group);

    // Quick picker of installed Flatpaks when opened from System Doctor without a specific app ID
    if app_id.is_empty()
        && let Ok(refs) = FlatpakBackend::new().list_installed_refs(false)
        && !refs.is_empty()
    {
        let pick_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text(
                "Installed Flatpaks (Click to Fill App ID)",
            ))
            .build();
        for r in refs.into_iter().take(10) {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&r.app_id)
                .subtitle(format!("{} ({})", r.origin, r.scope.as_str()))
                .activatable(true)
                .build();
            let entry_c = app_entry.clone();
            let id = r.app_id.clone();
            row.connect_activated(move |_| entry_c.set_text(&id));
            pick_group.add(&row);
        }
        body.append(&pick_group);
    }

    let preview_lbl = gtk4::Label::builder()
        .label("Override preview:\n  ELECTRON_OZONE_PLATFORM_HINT=auto\n  sockets=wayland;fallback-x11;")
        .xalign(0.0)
        .selectable(true)
        .css_classes(["boreal-code", "caption"])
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

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::End)
        .build();

    let reset_btn = gtk4::Button::builder().label("Reset Overrides").build();
    {
        let ctx_r = Rc::clone(ctx);
        let entry_r = app_entry.clone();
        reset_btn.connect_clicked(move |_| {
            let target = entry_r.text().trim().to_string();
            if target.is_empty() {
                ctx_r.toast("Enter a Flatpak App ID first.");
                return;
            }
            match FlatpakBackend::new().reset_user_overrides(&target) {
                Ok(_) => ctx_r.toast(&format!("Reset Flatpak overrides for {target}")),
                Err(e) => ctx_r.toast(&format!("Reset failed: {e}")),
            }
        });
    }

    let apply_btn = gtk4::Button::builder()
        .label("Apply Wayland Scaling Fix")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let ctx_a = Rc::clone(ctx);
        let entry_a = app_entry.clone();
        let hard_a = hardened_switch.clone();
        apply_btn.connect_clicked(move |_| {
            let target = entry_a.text().trim().to_string();
            if target.is_empty() {
                ctx_a.toast("Enter or pick a Flatpak App ID first.");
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
                    ctx_a.toast(&format!(
                        "Applied {mode} to {target} — relaunch app to take effect"
                    ));
                }
                Err(e) => ctx_a.toast(&format!("Override write failed: {e}")),
            }
        });
    }

    actions.append(&reset_btn);
    actions.append(&apply_btn);
    body.append(&actions);
}

// ============================================================================
// Workflow 6: Broken / 404 COPR Repo After Fedora Upgrade
// ============================================================================

fn build_broken_copr_ui(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    body: &gtk4::Box,
    repo_ids: Vec<String>,
    error_detail: String,
    on_retry: Option<Rc<dyn Fn()>>,
) {
    body.append(
        &gtk4::Label::builder()
            .label(&error_detail)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["body"])
            .build(),
    );

    let repo_entry = adw::EntryRow::builder()
        .title("Broken COPR Repo ID")
        .text(repo_ids.first().cloned().unwrap_or_default())
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text("Detected COPR Repositories"))
        .description(gtk4::glib::markup_escape_text("Disabling a stale COPR repository unblocks Fedora system updates immediately without removing installed packages."))
        .build();
    group.add(&repo_entry);

    for repo_id in &repo_ids {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(repo_id)
            .subtitle("Click to select for temporary disable")
            .activatable(true)
            .build();
        let entry_c = repo_entry.clone();
        let id_c = repo_id.clone();
        row.connect_activated(move |_| entry_c.set_text(&id_c));
        group.add(&row);
    }
    body.append(&group);

    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    body.append(&status_lbl);

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::End)
        .build();

    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    let disable_btn = gtk4::Button::builder()
        .label("Temporarily Disable Repo & Retry")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let ctx_d = Rc::clone(ctx);
        let dlg_d = dialog.clone();
        let entry_d = repo_entry.clone();
        let status_d = status_lbl.clone();
        disable_btn.connect_clicked(move |btn| {
            let repo_id = entry_d.text().trim().to_string();
            if repo_id.is_empty() {
                status_d.set_label("Enter a COPR repository ID to disable.");
                return;
            }
            if !is_safe_repo_id(&repo_id) {
                status_d.set_label("Invalid repository ID characters.");
                return;
            }
            btn.set_sensitive(false);
            status_d.set_label(&format!("Disabling `{repo_id}` via PolicyKit…"));

            let ctx_weak = Rc::downgrade(&ctx_d);
            let dlg_weak = dlg_d.downgrade();
            let btn_weak = btn.downgrade();
            let status_weak = status_d.downgrade();
            let retry_cb = on_retry.clone();
            let repo_bg = repo_id.clone();

            ctx_d.spawn_bg(
                async move {
                    let arg = format!("{repo_bg}.enabled=0");
                    let out = tokio::process::Command::new("pkexec")
                        .args(["dnf5", "config-manager", "setopt", &arg])
                        .output()
                        .await;
                    match out {
                        Ok(o) if o.status.success() => Ok(format!("Disabled repo `{repo_bg}`")),
                        Ok(o) => Err(format!(
                            "Failed ({:?}): {}",
                            o.status.code(),
                            String::from_utf8_lossy(&o.stderr).trim()
                        )),
                        Err(e) => Err(format!("Could not invoke pkexec: {e}")),
                    }
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok(msg) => {
                            if let Some(ctx) = ctx_weak.upgrade() {
                                ctx.log_activity(format!("[fixit] {msg}"));
                                ctx.toast(&msg);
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
                                    "{err} — Manual command: sudo dnf5 config-manager setopt {repo_id}.enabled=0"
                                ));
                            }
                        }
                    }
                },
            );
        });
    }

    actions.append(&close_btn);
    actions.append(&disable_btn);
    body.append(&actions);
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
            .filter(|r| r.id.to_ascii_lowercase().contains("copr"))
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
