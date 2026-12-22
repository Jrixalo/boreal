//! Pre-Commit Transaction Diff & Live Console `adw::Dialog`.
//!
//! Wired into:
//! - App Detail (`detail.rs`): Install, Remove, Compare-Sources Install, and 6-Phase Migrate
//! - Updates (`updates.rs`): Lane 1 Instant Review & Lane 2 System/Firmware Review
//! - Blueprints (`power.rs`): Workstation Blueprint Apply
//!
//! Displays `+ Installing`, `⇄ Replacing`, `- Removing`, download vs. net disk delta,
//! `[Include Recommends]` toggle (mapped to allowlisted `install_weak_deps`), copyable
//! equivalent `boreal` CLI command (`[Copy Command]`), collapsible `[>_ Live Console]`
//! `gtk4::TextView` streaming real execution output, `[Copy Redacted Log]`, and
//! one-click Fix-It error recovery.

use crate::daemon_client::DaemonClient;
use crate::state::{AppContext, format_bytes};
use crate::views::fixit::{FixItCallbacks, classify_error_to_fixit, open_fixit_dialog};
use crate::views::widgets::build_pill;
use boreal_backends::{
    DevToolBackend, DevToolsBackend, Dnf5Backend, FlatpakBackend, MigrationExecOptions,
    MigrationPlan, ResolvedPlan, TwoLanePlan, TxOperation, TxRequest, UpdateItem,
};
use boreal_core::{BlueprintDrift, InstallScope, SourceKind};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::process::Stdio;
use std::rc::Rc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

/// Grouping bucket inside the Pre-Commit Transaction Diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxDiffSection {
    Installing,
    Replacing,
    Removing,
}

impl TxDiffSection {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Installing => "+",
            Self::Replacing => "⇄",
            Self::Removing => "-",
        }
    }

    pub fn pill_css(self) -> &'static str {
        match self {
            Self::Installing => "pill-safe",
            Self::Replacing => "pill-accent",
            Self::Removing => "pill-danger",
        }
    }
}

/// One row inside `+ Installing`, `⇄ Replacing`, or `- Removing`.
#[derive(Debug, Clone)]
pub struct TxDiffItem {
    pub section: TxDiffSection,
    pub name: String,
    pub detail: String,
    pub download_bytes: u64,
    pub disk_delta_bytes: i64,
}

/// Concrete backend execution payload backing a [`TxPreviewSpec`].
#[derive(Debug, Clone)]
pub enum TxActionKind {
    FlatpakInstall {
        display_name: String,
        origin: String,
        target: String,
        scope: InstallScope,
    },
    FlatpakRemove {
        display_name: String,
        app_id: String,
        scope: InstallScope,
        clear_cache: bool,
        delete_data: bool,
        snapshot_first: bool,
    },
    FlatpakMigrate {
        plan: MigrationPlan,
        dry_run: bool,
    },
    RpmInstall {
        targets: Vec<String>,
        allow_replace: bool,
    },
    RpmRemove {
        targets: Vec<String>,
    },
    HomebrewInstall {
        display_name: String,
        formula: String,
    },
    Lane1Updates {
        items: Vec<UpdateItem>,
    },
    Lane2Updates {
        plan: TwoLanePlan,
    },
    BlueprintApply {
        blueprint_name: String,
        file_hint: Option<String>,
        drift: BlueprintDrift,
    },
}

/// Complete specification for opening the Pre-Commit Transaction Diff & Live Console dialog.
#[derive(Debug, Clone)]
pub struct TxPreviewSpec {
    pub title: String,
    pub subtitle: String,
    pub action: TxActionKind,
    pub items: Vec<TxDiffItem>,
    pub total_download_bytes: u64,
    pub net_disk_delta_bytes: i64,
    pub supports_recommends_toggle: bool,
    pub initial_include_recommends: bool,
    pub primary_button_label: String,
    pub destructive: bool,
}

impl TxPreviewSpec {
    /// Count `(installing, replacing, removing)` rows in this preview.
    pub fn section_counts(&self) -> (usize, usize, usize) {
        let mut ins = 0usize;
        let mut rep = 0usize;
        let mut rem = 0usize;
        for item in &self.items {
            match item.section {
                TxDiffSection::Installing => ins += 1,
                TxDiffSection::Replacing => rep += 1,
                TxDiffSection::Removing => rem += 1,
            }
        }
        (ins, rep, rem)
    }

    /// Build the exact equivalent `boreal` CLI command for copy-paste reproducibility.
    pub fn equivalent_cli_command(&self, include_recommends: bool) -> String {
        match &self.action {
            TxActionKind::FlatpakInstall {
                origin,
                target,
                scope,
                ..
            } => format!(
                "boreal install {target} --source {origin} --scope {}",
                scope.as_str()
            ),
            TxActionKind::FlatpakRemove {
                app_id,
                scope,
                delete_data,
                snapshot_first,
                ..
            } => {
                let mut cmd = format!("boreal remove {app_id} --scope {}", scope.as_str());
                if *delete_data {
                    cmd.push_str(" --zap");
                }
                if *snapshot_first {
                    cmd.push_str(" --snapshot-first");
                }
                cmd
            }
            TxActionKind::FlatpakMigrate { plan, .. } => {
                let mut cmd = format!(
                    "boreal migrate {} --from {} --to {} --scope {}",
                    plan.from_app_id,
                    plan.from_remote,
                    plan.to_remote,
                    plan.scope.as_str()
                );
                if plan.to_app_id != plan.from_app_id {
                    cmd.push_str(&format!(" --to-id {}", plan.to_app_id));
                }
                if plan.downgrade_risk.is_some() {
                    cmd.push_str(" --ack-downgrade");
                }
                cmd
            }
            TxActionKind::RpmInstall {
                targets,
                allow_replace,
            } => {
                let target_str = targets.join(" ");
                let mut cmd = format!("boreal install {target_str} --source rpm");
                if *allow_replace {
                    cmd.push_str(" --allow-replace");
                }
                if !include_recommends {
                    cmd.push_str(" --no-recommends");
                }
                cmd
            }
            TxActionKind::RpmRemove { targets } => {
                format!("boreal remove {} --source rpm", targets.join(" "))
            }
            TxActionKind::HomebrewInstall { formula, .. } => {
                format!("boreal install {formula} --source homebrew")
            }
            TxActionKind::Lane1Updates { .. } => "boreal update --lane instant".to_string(),
            TxActionKind::Lane2Updates { .. } => {
                if include_recommends {
                    "boreal update --lane system --diff".to_string()
                } else {
                    "boreal update --lane system --diff # install_weak_deps=False".to_string()
                }
            }
            TxActionKind::BlueprintApply { file_hint, .. } => {
                let path = file_hint.as_deref().unwrap_or("workstation.yaml");
                format!("boreal blueprint apply {path}")
            }
        }
    }

    fn daemon_coord_tuple(&self) -> (&'static str, &'static str, String) {
        match &self.action {
            TxActionKind::FlatpakInstall { target, .. } => (
                "flatpak",
                "install",
                serde_json::to_string(&vec![target]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakRemove { app_id, .. } => (
                "flatpak",
                "remove",
                serde_json::to_string(&vec![app_id]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakMigrate { plan, .. } => (
                "flatpak",
                "migrate",
                serde_json::to_string(&vec![&plan.from_app_id, &plan.to_remote])
                    .unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::RpmInstall { targets, .. } => (
                "dnf5",
                "install",
                serde_json::to_string(targets).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::RpmRemove { targets } => (
                "dnf5",
                "remove",
                serde_json::to_string(targets).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::HomebrewInstall { formula, .. } => (
                "homebrew",
                "install",
                serde_json::to_string(&vec![formula]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::Lane1Updates { items } => {
                let ids: Vec<&str> = items.iter().map(|i| i.pkg_name.as_str()).collect();
                (
                    "flatpak",
                    "upgrade",
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
                )
            }
            TxActionKind::Lane2Updates { plan } => {
                let ids: Vec<&str> = plan
                    .lane2_offline_reboot
                    .iter()
                    .map(|i| i.pkg_name.as_str())
                    .collect();
                (
                    "dnf5",
                    "offline_upgrade",
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
                )
            }
            TxActionKind::BlueprintApply { blueprint_name, .. } => (
                "blueprint",
                "apply",
                serde_json::to_string(&vec![blueprint_name]).unwrap_or_else(|_| "[]".into()),
            ),
        }
    }

    fn primary_target_hint(&self) -> Option<String> {
        match &self.action {
            TxActionKind::FlatpakInstall { target, .. } => Some(target.clone()),
            TxActionKind::FlatpakRemove { app_id, .. } => Some(app_id.clone()),
            TxActionKind::FlatpakMigrate { plan, .. } => Some(plan.from_app_id.clone()),
            TxActionKind::RpmInstall { targets, .. } | TxActionKind::RpmRemove { targets } => {
                targets.first().cloned()
            }
            TxActionKind::HomebrewInstall { formula, .. } => Some(formula.clone()),
            _ => None,
        }
    }
}

/// Format a signed disk-space delta (`+14.2 MiB`, `-8.0 MiB`, `0 B`).
pub fn format_signed_bytes(delta: i64) -> String {
    if delta == 0 {
        "0 B".to_string()
    } else if delta > 0 {
        format!("+{}", format_bytes(delta as u64))
    } else {
        format!("-{}", format_bytes(delta.unsigned_abs()))
    }
}

/// Redact sensitive user paths, auth tokens, emails, IPv4s, and MACs from console logs
/// before copying to the clipboard (`[Copy Redacted Log]`).
pub fn redact_log_text(raw: &str) -> String {
    let current_user = std::env::var("USER")
        .ok()
        .filter(|u| u.len() >= 2 && u != "root");

    let mut out_lines = Vec::new();
    for line in raw.lines() {
        let mut s = redact_home_paths(line);
        if let Some(ref user) = current_user {
            s = s.replace(&format!("/run/user/{user}"), "/run/user/<REDACTED>");
        }
        s = redact_secret_keyvals(&s);
        s = redact_tokens_and_network(&s);
        out_lines.push(s);
    }
    out_lines.join("\n")
}

/// Present the reusable Pre-Commit Transaction Diff & Live Console `adw::Dialog`.
pub fn open_tx_dialog(ctx: &Rc<AppContext>, spec: TxPreviewSpec) {
    let dialog = adw::Dialog::builder()
        .title(&spec.title)
        .content_width(720)
        .content_height(620)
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

    if !spec.subtitle.is_empty() {
        body.append(
            &gtk4::Label::builder()
                .label(&spec.subtitle)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label"])
                .build(),
        );
    }

    let spec_state = Rc::new(RefCell::new(spec.clone()));
    let include_recommends = Rc::new(Cell::new(spec.initial_include_recommends));

    // 1. Summary Metrics Strip (+ Installing, ⇄ Replacing, - Removing, Download vs. Net Disk Delta)
    let metrics_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    body.append(&metrics_box);

    // 2. Optional `[Include Recommends]` Switch (`install_weak_deps`)
    let recommends_switch = if spec.supports_recommends_toggle {
        let g = adw::PreferencesGroup::new();
        let sw = adw::SwitchRow::builder().use_markup(false)
            .title("Include Recommends (install_weak_deps)")
            .subtitle("Maps to DNF5's allowlisted `install_weak_deps` config key. Disable for minimal installs.")
            .active(spec.initial_include_recommends)
            .build();
        g.add(&sw);
        body.append(&g);
        Some(sw)
    } else {
        None
    };

    // 3. Copyable Equivalent `boreal` CLI Command
    let cli_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let cli_label = gtk4::Label::builder()
        .label(spec.equivalent_cli_command(spec.initial_include_recommends))
        .xalign(0.0)
        .hexpand(true)
        .selectable(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["boreal-code", "caption"])
        .build();
    let copy_cmd_btn = gtk4::Button::builder()
        .label("Copy Command")
        .valign(gtk4::Align::Center)
        .build();
    {
        let lbl = cli_label.clone();
        let ctx_c = Rc::clone(ctx);
        copy_cmd_btn.connect_clicked(move |btn| {
            let text = lbl.text();
            btn.clipboard().set_text(&text);
            ctx_c.toast("Copied equivalent boreal CLI command");
        });
    }
    cli_row.append(&cli_label);
    cli_row.append(&copy_cmd_btn);
    body.append(&cli_row);

    // 4. Structured Diff Container (+ Installing / ⇄ Replacing / - Removing)
    let diff_container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    body.append(&diff_container);

    let render_diff: Rc<dyn Fn()> = {
        let spec_state = Rc::clone(&spec_state);
        let metrics_box = metrics_box.clone();
        let diff_container = diff_container.clone();
        Rc::new(move || {
            let sp = spec_state.borrow();
            while let Some(ch) = metrics_box.first_child() {
                metrics_box.remove(&ch);
            }
            let (ins, rep, rem) = sp.section_counts();
            if ins > 0 {
                metrics_box.append(&build_pill(
                    &format!("+ {ins} Installing"),
                    "pill-safe",
                    None,
                ));
            }
            if rep > 0 {
                metrics_box.append(&build_pill(
                    &format!("⇄ {rep} Replacing"),
                    "pill-accent",
                    None,
                ));
            }
            if rem > 0 {
                metrics_box.append(&build_pill(
                    &format!("- {rem} Removing"),
                    "pill-danger",
                    None,
                ));
            }
            metrics_box.append(&build_pill(
                &format!("Download: {}", format_bytes(sp.total_download_bytes)),
                "pill-muted",
                None,
            ));
            metrics_box.append(&build_pill(
                &format!("Net Disk: {}", format_signed_bytes(sp.net_disk_delta_bytes)),
                if sp.net_disk_delta_bytes < 0 {
                    "pill-safe"
                } else {
                    "pill-muted"
                },
                None,
            ));

            while let Some(ch) = diff_container.first_child() {
                diff_container.remove(&ch);
            }

            if sp.items.is_empty() {
                let g = adw::PreferencesGroup::new();
                g.add(
                    &adw::ActionRow::builder()
                        .use_markup(false)
                        .title("No package deltas queued")
                        .subtitle(
                            "Click the action button below to verify or run against live backends.",
                        )
                        .build(),
                );
                diff_container.append(&g);
                return;
            }

            for (sec, title) in [
                (TxDiffSection::Installing, "+ Installing"),
                (TxDiffSection::Replacing, "⇄ Replacing"),
                (TxDiffSection::Removing, "- Removing"),
            ] {
                let group_items: Vec<&TxDiffItem> =
                    sp.items.iter().filter(|i| i.section == sec).collect();
                if group_items.is_empty() {
                    continue;
                }
                let g = adw::PreferencesGroup::builder()
                    .title(gtk4::glib::markup_escape_text(&format!(
                        "{title} ({})",
                        group_items.len()
                    )))
                    .build();
                for item in group_items.iter().take(40) {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(format!("{} {}", sec.symbol(), item.name))
                        .subtitle(&item.detail)
                        .build();
                    if item.download_bytes > 0 {
                        row.add_suffix(&build_pill(
                            &format!("{} dl", format_bytes(item.download_bytes)),
                            "pill-muted",
                            None,
                        ));
                    }
                    if item.disk_delta_bytes != 0 {
                        row.add_suffix(&build_pill(
                            &format_signed_bytes(item.disk_delta_bytes),
                            sec.pill_css(),
                            None,
                        ));
                    }
                    g.add(&row);
                }
                if group_items.len() > 40 {
                    g.add(
                        &adw::ActionRow::builder()
                            .use_markup(false)
                            .title(format!("… and {} more item(s)", group_items.len() - 40))
                            .build(),
                    );
                }
                diff_container.append(&g);
            }
        })
    };
    render_diff();

    // 5. Collapsible `[>_ Live Console]` TextView + `[Copy Redacted Log]`
    let console_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();

    let console_buf = gtk4::TextBuffer::new(None);
    console_buf.set_text("Ready. Click the primary action button to run and stream live output.\n");
    let console_view = gtk4::TextView::builder()
        .buffer(&console_buf)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .build();
    let console_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(150)
        .max_content_height(220)
        .child(&console_view)
        .css_classes(["boreal-console"])
        .build();
    console_box.append(&console_scroll);

    let console_tools = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .build();
    let copy_log_btn = gtk4::Button::builder()
        .label("Copy Redacted Log")
        .css_classes(["flat", "caption"])
        .build();
    {
        let buf = console_buf.clone();
        let ctx_c = Rc::clone(ctx);
        copy_log_btn.connect_clicked(move |btn| {
            let raw = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            let redacted = redact_log_text(&raw);
            btn.clipboard().set_text(&redacted);
            ctx_c.toast("Copied redacted transaction log to clipboard");
        });
    }
    console_tools.append(&copy_log_btn);
    console_box.append(&console_tools);

    let console_expander = gtk4::Expander::builder()
        .label(">_ Live Console")
        .expanded(false)
        .child(&console_box)
        .build();
    body.append(&console_expander);

    // Actionable Fix-It Recovery Slot (revealed automatically if execution or re-plan fails)
    let fixit_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .visible(false)
        .build();
    body.append(&fixit_bar);

    // Wire `[Include Recommends]` toggle -> updates CLI command + live DNF5 dry-run re-plan
    if let Some(ref sw) = recommends_switch {
        let ctx_r = Rc::clone(ctx);
        let spec_r = Rc::clone(&spec_state);
        let inc_r = Rc::clone(&include_recommends);
        let cli_lbl = cli_label.clone();
        let render_r = Rc::clone(&render_diff);
        let buf_r = console_buf.clone();

        sw.connect_active_notify(move |row| {
            let val = row.is_active();
            inc_r.set(val);
            let action_clone = spec_r.borrow().action.clone();
            cli_lbl.set_label(&spec_r.borrow().equivalent_cli_command(val));

            // If this is an RPM install/upgrade, re-solve dry-run via Dnf5Backend with install_weak_deps
            let req_opt = match action_clone {
                TxActionKind::RpmInstall {
                    targets,
                    allow_replace,
                } => {
                    let mut req = TxRequest::install(targets);
                    req.allow_erasing = allow_replace;
                    req.install_weak_deps = Some(val);
                    Some(req)
                }
                TxActionKind::Lane2Updates { .. } => {
                    let mut req = TxRequest::upgrade_all(true);
                    req.install_weak_deps = Some(val);
                    Some(req)
                }
                _ => None,
            };

            if let Some(req) = req_opt {
                append_console_line(
                    &buf_r,
                    &format!("Re-resolving DNF5 dry-run (install_weak_deps={val})…"),
                );
                let spec_weak = Rc::clone(&spec_r);
                let render_weak = Rc::clone(&render_r);
                let buf_weak = buf_r.downgrade();
                ctx_r.spawn_bg(
                    async move { Dnf5Backend::new().plan_goal(&req).await },
                    move |res| {
                        let Some(tb) = buf_weak.upgrade() else {
                            return;
                        };
                        match res {
                            Ok(plan) => {
                                apply_resolved_plan(&mut spec_weak.borrow_mut(), &plan);
                                render_weak();
                                append_console_line(
                                    &tb,
                                    &format!(
                                        "Dry-run updated: {} package(s), download {}, net disk {}.",
                                        plan.deltas.len(),
                                        format_bytes(plan.total_download_bytes),
                                        format_signed_bytes(plan.net_install_bytes)
                                    ),
                                );
                            }
                            Err(err) => {
                                append_console_line(
                                    &tb,
                                    &format!("DNF5 re-plan note: {}", err.summary),
                                );
                            }
                        }
                    },
                );
            }
        });
    }

    // 6. Footer Action Buttons (Cancel / Close + Primary Execute)
    let footer = gtk4::Box::builder()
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

    let exec_btn = gtk4::Button::builder()
        .label(&spec.primary_button_label)
        .css_classes(if spec.destructive {
            ["destructive-action", "pill"]
        } else {
            ["suggested-action", "pill"]
        })
        .build();

    {
        let ctx_e = Rc::clone(ctx);
        let spec_e = Rc::clone(&spec_state);
        let inc_e = Rc::clone(&include_recommends);
        let buf_e = console_buf.clone();
        let exp_e = console_expander.clone();
        let fixit_e = fixit_bar.clone();
        let dlg_e = dialog.clone();

        exec_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            exp_e.set_expanded(true);
            fixit_e.set_visible(false);
            while let Some(ch) = fixit_e.first_child() {
                fixit_e.remove(&ch);
            }

            let snap = spec_e.borrow().clone();
            let weak_deps = inc_e.get();
            let (backend_name, op_name, targets_json) = snap.daemon_coord_tuple();
            let job_id = ctx_e.start_activity(snap.title.clone(), backend_name);

            buf_e.set_text("");
            append_console_line(
                &buf_e,
                &format!("$ {}", snap.equivalent_cli_command(weak_deps)),
            );

            let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<String, String>>();

            let action_bg = snap.action.clone();
            let line_tx_bg = line_tx.clone();
            ctx_e.runtime().spawn(async move {
                // Transparently coordinate with `boreald` ONLY if already running (never wakes it!).
                if let Some(tx_id) =
                    DaemonClient::enqueue_plan_if_running(backend_name, op_name, &targets_json)
                        .await
                {
                    let _ =
                        line_tx_bg.send(format!("[boreald] Recorded transaction {tx_id} in queue"));
                }
                let result = execute_tx_action(action_bg, weak_deps, line_tx_bg).await;
                let _ = done_tx.send(result);
            });

            // Stream real console lines live onto the GTK main thread
            let buf_stream = buf_e.clone();
            let ctx_stream = Rc::downgrade(&ctx_e);
            glib::MainContext::default().spawn_local(async move {
                while let Some(line) = line_rx.recv().await {
                    append_console_line(&buf_stream, &line);
                    if let Some(ctx) = ctx_stream.upgrade() {
                        ctx.log_activity(line);
                    }
                }
            });

            // Handle final completion & surface Fix-It Recovery if an error occurred
            let btn_weak = btn.downgrade();
            let buf_done = buf_e.clone();
            let fixit_done = fixit_e.clone();
            let dlg_done = dlg_e.clone();
            let ctx_done = Rc::downgrade(&ctx_e);
            let target_hint = snap.primary_target_hint();
            glib::MainContext::default().spawn_local(async move {
                let Ok(res) = done_rx.await else {
                    return;
                };
                if let Some(b) = btn_weak.upgrade() {
                    b.set_sensitive(true);
                }
                let Some(ctx) = ctx_done.upgrade() else {
                    return;
                };
                match res {
                    Ok(summary) => {
                        append_console_line(&buf_done, &format!("[OK] {summary}"));
                        ctx.finish_activity(job_id, true, &summary);
                        ctx.toast(&summary);
                    }
                    Err(err) => {
                        append_console_line(&buf_done, &format!("[ERROR] {err}"));
                        ctx.finish_activity(job_id, false, &err);
                        ctx.toast(&format!("Transaction failed: {err}"));

                        if let Some(scenario) =
                            classify_error_to_fixit(&err, target_hint.as_deref())
                        {
                            fixit_done.append(
                                &gtk4::Label::builder()
                                    .label("Suggested Recovery Available:")
                                    .hexpand(true)
                                    .xalign(0.0)
                                    .css_classes(["caption", "dim-label"])
                                    .build(),
                            );
                            let fix_btn = gtk4::Button::builder()
                                .label("Open Fix-It Assistant…")
                                .css_classes(["suggested-action"])
                                .build();
                            let ctx_f = Rc::clone(&ctx);
                            let dlg_f = dlg_done.clone();
                            fix_btn.connect_clicked(move |_| {
                                dlg_f.close();
                                open_fixit_dialog(
                                    &ctx_f,
                                    scenario.clone(),
                                    FixItCallbacks::default(),
                                );
                            });
                            fixit_done.append(&fix_btn);
                            fixit_done.set_visible(true);
                        }
                    }
                }
            });
        });
    }

    footer.append(&close_btn);
    footer.append(&exec_btn);
    body.append(&footer);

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

fn apply_resolved_plan(spec: &mut TxPreviewSpec, plan: &ResolvedPlan) {
    spec.total_download_bytes = plan.total_download_bytes;
    spec.net_disk_delta_bytes = plan.net_install_bytes;
    spec.items = plan
        .deltas
        .iter()
        .map(|d| {
            let act = d.action.to_ascii_lowercase();
            let section = if act.contains("remove") || act.contains("erase") {
                TxDiffSection::Removing
            } else if act.contains("upgrade")
                || act.contains("replace")
                || act.contains("downgrade")
                || act.contains("obsolete")
            {
                TxDiffSection::Replacing
            } else {
                TxDiffSection::Installing
            };
            TxDiffItem {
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
            }
        })
        .collect();
}

fn append_console_line(buf: &gtk4::TextBuffer, line: &str) {
    let mut end = buf.end_iter();
    buf.insert(&mut end, line);
    buf.insert(&mut end, "\n");
}

async fn execute_tx_action(
    action: TxActionKind,
    include_recommends: bool,
    log_tx: mpsc::UnboundedSender<String>,
) -> Result<String, String> {
    match action {
        TxActionKind::FlatpakInstall {
            display_name,
            origin,
            target,
            scope,
        } => {
            let scope_flag = if scope == InstallScope::User {
                "--user"
            } else {
                "--system"
            };
            run_streaming_command(
                "flatpak",
                &[
                    "install",
                    scope_flag,
                    "-y",
                    "--noninteractive",
                    &origin,
                    &target,
                ],
                &log_tx,
            )
            .await?;
            Ok(format!("Installed {display_name} ({origin})"))
        }
        TxActionKind::FlatpakRemove {
            display_name,
            app_id,
            scope,
            clear_cache,
            delete_data,
            snapshot_first,
        } => {
            let fp = FlatpakBackend::new();
            if snapshot_first {
                let _ = log_tx.send(format!("Taking pre-uninstall CoW snapshot of {app_id}…"));
                match fp.snapshot_app_data(&app_id, Some("Pre-uninstall safety snapshot")) {
                    Ok(snap) => {
                        let _ = log_tx.send(format!(
                            "Snapshot {} saved ({})",
                            snap.snapshot_id,
                            format_bytes(snap.original_bytes)
                        ));
                    }
                    Err(e) => {
                        let _ = log_tx.send(format!("Snapshot skipped: {e}"));
                    }
                }
            }
            if clear_cache {
                let cache_dir = fp.paths().var_app_dir.join(&app_id).join("cache");
                if cache_dir.is_dir() && std::fs::remove_dir_all(&cache_dir).is_ok() {
                    let _ = log_tx.send(format!("Cleared cache directory {}", cache_dir.display()));
                }
            }
            let scope_flag = if scope == InstallScope::User {
                "--user"
            } else {
                "--system"
            };
            let mut args = vec!["uninstall", scope_flag, "-y", "--noninteractive"];
            if delete_data {
                args.push("--delete-data");
            }
            args.push(&app_id);
            run_streaming_command("flatpak", &args, &log_tx).await?;
            Ok(format!("Removed {display_name}"))
        }
        TxActionKind::FlatpakMigrate { plan, dry_run } => {
            let _ = log_tx.send(format!(
                "Executing 6-phase migration: {} ({}) -> {} ({}) [dry_run={dry_run}]",
                plan.from_app_id, plan.from_remote, plan.to_app_id, plan.to_remote
            ));
            let outcome = FlatpakBackend::new()
                .execute_migration(
                    &plan,
                    &MigrationExecOptions {
                        acknowledge_downgrade_risk: true,
                        allow_while_running: false,
                        dry_run,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            for step in &outcome.steps {
                let detail = step.detail.as_deref().unwrap_or("");
                let _ = log_tx.send(format!(
                    "  [{:?}] {} {}",
                    step.phase, step.description, detail
                ));
            }
            if outcome.succeeded {
                Ok(outcome.summary)
            } else {
                Err(outcome.summary)
            }
        }
        TxActionKind::RpmInstall {
            targets,
            allow_replace,
        } => {
            let _ = log_tx.send(format!(
                "Validating RPM plan via dnf5daemon (install_weak_deps={include_recommends}, allow_erasing={allow_replace})…"
            ));
            let mut req = TxRequest::install(targets.clone());
            req.allow_erasing = allow_replace;
            req.install_weak_deps = Some(include_recommends);
            match Dnf5Backend::new().plan_goal(&req).await {
                Ok(plan) => {
                    let _ = log_tx.send(format!(
                        "Plan verified: {} item(s), download {}, net disk {}",
                        plan.deltas.len(),
                        format_bytes(plan.total_download_bytes),
                        format_signed_bytes(plan.net_install_bytes)
                    ));
                }
                Err(fail) => {
                    let _ = log_tx.send(format!("Solver blocked: {}", fail.summary));
                    for p in &fail.problems {
                        let _ = log_tx.send(format!("  - {p}"));
                    }
                    return Err(fail.summary);
                }
            }

            let mut args: Vec<String> = vec![
                "dnf5".to_string(),
                "install".to_string(),
                "-y".to_string(),
                format!(
                    "--setopt=install_weak_deps={}",
                    if include_recommends { "True" } else { "False" }
                ),
            ];
            if allow_replace {
                args.push("--allowerasing".to_string());
            }
            args.push("--".to_string());
            args.extend(targets.clone());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_streaming_command("pkexec", &arg_refs, &log_tx).await?;
            Ok(format!("Installed RPM(s): {}", targets.join(", ")))
        }
        TxActionKind::RpmRemove { targets } => {
            let mut args: Vec<String> = vec![
                "dnf5".to_string(),
                "remove".to_string(),
                "-y".to_string(),
                "--".to_string(),
            ];
            args.extend(targets.clone());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_streaming_command("pkexec", &arg_refs, &log_tx).await?;
            Ok(format!("Removed RPM(s): {}", targets.join(", ")))
        }
        TxActionKind::HomebrewInstall {
            display_name,
            formula,
        } => {
            let _ = log_tx.send(format!("Installing Homebrew formula `{formula}`…"));
            let out = DevToolsBackend::new()
                .install_tool("homebrew", &formula)
                .await
                .map_err(|e| e.to_string())?;
            for l in out.lines() {
                let _ = log_tx.send(l.to_string());
            }
            Ok(format!("Installed {display_name} via Homebrew"))
        }
        TxActionKind::Lane1Updates { items } => {
            let has_sys = items
                .iter()
                .any(|i| i.source_kind == SourceKind::Flatpak && i.scope == InstallScope::System);
            let has_user = items
                .iter()
                .any(|i| i.source_kind == SourceKind::Flatpak && i.scope == InstallScope::User);
            if has_sys {
                run_streaming_command(
                    "flatpak",
                    &["update", "--system", "-y", "--noninteractive"],
                    &log_tx,
                )
                .await?;
            }
            if has_user {
                run_streaming_command(
                    "flatpak",
                    &["update", "--user", "-y", "--noninteractive"],
                    &log_tx,
                )
                .await?;
            }
            if !has_sys && !has_user {
                let _ = log_tx.send("No Flatpak Lane 1 updates required execution.".to_string());
            }
            Ok(format!("Updated {} Lane 1 instant item(s)", items.len()))
        }
        TxActionKind::Lane2Updates { plan } => {
            let _ = log_tx.send(format!(
                "Checking Lane 2 offline plan ({} item(s), install_weak_deps={include_recommends})…",
                plan.lane2_offline_reboot.len()
            ));
            let mut req = TxRequest::upgrade_all(true);
            req.operation = TxOperation::OfflineUpgrade;
            req.install_weak_deps = Some(include_recommends);
            match Dnf5Backend::new().plan_goal(&req).await {
                Ok(resolved) => {
                    let _ = log_tx.send(format!(
                        "Verified {} offline RPM delta(s) · download {}",
                        resolved.deltas.len(),
                        format_bytes(resolved.total_download_bytes)
                    ));
                }
                Err(fail) => {
                    for p in &fail.problems {
                        let _ = log_tx.send(format!("  - {p}"));
                    }
                    return Err(fail.summary);
                }
            }
            let weak_opt = format!(
                "--setopt=install_weak_deps={}",
                if include_recommends { "True" } else { "False" }
            );
            run_streaming_command(
                "pkexec",
                &["dnf5", "offline-upgrade", "download", "-y", &weak_opt],
                &log_tx,
            )
            .await?;
            Ok("Staged Lane 2 offline update cleanly — applies on next restart".to_string())
        }
        TxActionKind::BlueprintApply {
            blueprint_name,
            drift,
            ..
        } => {
            let _ = log_tx.send(format!(
                "Converging workstation blueprint `{blueprint_name}`…"
            ));
            let mut applied = 0usize;
            for app in &drift.missing_apps {
                let scope_flag = if app.scope.as_deref() == Some("user") {
                    "--user"
                } else {
                    "--system"
                };
                let _ = log_tx.send(format!("+ Installing {} from {}", app.id, app.source));
                run_streaming_command(
                    "flatpak",
                    &[
                        "install",
                        scope_flag,
                        "-y",
                        "--noninteractive",
                        &app.source,
                        &app.id,
                    ],
                    &log_tx,
                )
                .await?;
                applied += 1;
            }
            for cli in &drift.missing_cli_tools {
                let provider = cli.atomic_backend.as_deref().unwrap_or("homebrew");
                let _ = log_tx.send(format!("+ Installing CLI tool {} ({provider})", cli.name));
                if provider.eq_ignore_ascii_case("homebrew") {
                    let out = DevToolsBackend::new()
                        .install_tool("homebrew", &cli.name)
                        .await
                        .map_err(|e| e.to_string())?;
                    for l in out.lines() {
                        let _ = log_tx.send(l.to_string());
                    }
                    applied += 1;
                } else {
                    run_streaming_command(
                        "pkexec",
                        &["dnf5", "install", "-y", "--", &cli.name],
                        &log_tx,
                    )
                    .await?;
                    applied += 1;
                }
            }
            Ok(format!(
                "Applied blueprint `{blueprint_name}` ({applied} item(s) converged)"
            ))
        }
    }
}

/// Spawn a subprocess and stream stdout + stderr lines live into `log_tx`.
async fn run_streaming_command(
    program: &str,
    args: &[&str],
    log_tx: &mpsc::UnboundedSender<String>,
) -> Result<(), String> {
    let _ = log_tx.send(format!("-> {program} {}", args.join(" ")));
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut last_err_line = String::new();

    let tx_out = log_tx.clone();
    let out_task = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_out.send(line);
                }
            }
        }
    });

    let tx_err = log_tx.clone();
    let err_task = tokio::spawn(async move {
        let mut collected = Vec::new();
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    collected.push(line.clone());
                    let _ = tx_err.send(line);
                }
            }
        }
        collected
    });

    let status = child
        .wait()
        .await
        .map_err(|e| format!("failed waiting on `{program}`: {e}"))?;
    let _ = out_task.await;
    if let Ok(err_lines) = err_task.await
        && let Some(last) = err_lines.last()
    {
        last_err_line = last.clone();
    }

    if status.success() {
        Ok(())
    } else if last_err_line.is_empty() {
        Err(format!("`{program}` exited with {:?}", status.code()))
    } else {
        Err(last_err_line)
    }
}

// ============================================================================
// Pure Log Redaction Helpers (zero regex dependency)
// ============================================================================

fn redact_home_paths(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("/home/") {
        result.push_str(&rest[..idx]);
        result.push_str("/home/<REDACTED>");
        let after = &rest[idx + 6..];
        let end = after
            .find(['/', ' ', '\t', ':', '"', '\'', ')', ',', ';'])
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn redact_secret_keyvals(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    for marker in [
        "authorization:",
        "bearer ",
        "token=",
        "password=",
        "secret=",
        "api_key=",
    ] {
        if let Some(pos) = lower.find(marker) {
            let prefix = &line[..pos + marker.len()];
            return format!("{prefix}<REDACTED>");
        }
    }
    line.to_string()
}

fn redact_tokens_and_network(line: &str) -> String {
    let tokens: Vec<String> = line
        .split(' ')
        .map(|tok| {
            let trimmed =
                tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '"' | '\''));
            if looks_like_email(trimmed) {
                tok.replace(trimmed, "<REDACTED_EMAIL>")
            } else if looks_like_non_loopback_ipv4(trimmed) {
                tok.replace(trimmed, "<REDACTED_IP>")
            } else if looks_like_mac(trimmed) {
                tok.replace(trimmed, "<REDACTED_MAC>")
            } else {
                tok.to_string()
            }
        })
        .collect();
    tokens.join(" ")
}

fn looks_like_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !local.contains('/')
        && !domain.contains('/')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn looks_like_non_loopback_ipv4(s: &str) -> bool {
    let host = s.split(':').next().unwrap_or(s);
    if host == "127.0.0.1" || host == "0.0.0.0" {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && p.parse::<u8>().is_ok())
}

fn looks_like_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_paths_secrets_emails_ips_and_macs() {
        let sample = concat!(
            "Opening /home/alice/.var/app/org.mozilla.firefox\n",
            "Authorization: Bearer super-secret-token-123\n",
            "Uploaded by alice@example.com from 192.168.1.42 (aa:bb:cc:dd:ee:ff) via 127.0.0.1\n",
            "api_key=sk-live-99999"
        );
        let clean = redact_log_text(sample);
        assert!(clean.contains("/home/<REDACTED>/.var/app/org.mozilla.firefox"));
        assert!(!clean.contains("alice"));
        assert!(!clean.contains("super-secret-token-123"));
        assert!(clean.contains("<REDACTED_EMAIL>"));
        assert!(clean.contains("<REDACTED_IP>"));
        assert!(clean.contains("<REDACTED_MAC>"));
        assert!(clean.contains("127.0.0.1"));
        assert!(!clean.contains("sk-live-99999"));
    }

    #[test]
    fn equivalent_cli_command_reflects_recommends_toggle() {
        let spec = TxPreviewSpec {
            title: "Install ripgrep".to_string(),
            subtitle: String::new(),
            action: TxActionKind::RpmInstall {
                targets: vec!["ripgrep".to_string()],
                allow_replace: true,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Install".to_string(),
            destructive: false,
        };
        assert_eq!(
            spec.equivalent_cli_command(true),
            "boreal install ripgrep --source rpm --allow-replace"
        );
        assert_eq!(
            spec.equivalent_cli_command(false),
            "boreal install ripgrep --source rpm --allow-replace --no-recommends"
        );

        let remove_spec = TxPreviewSpec {
            title: "Remove Firefox".into(),
            subtitle: String::new(),
            action: TxActionKind::FlatpakRemove {
                display_name: "Firefox".into(),
                app_id: "org.mozilla.firefox".into(),
                scope: InstallScope::System,
                clear_cache: true,
                delete_data: true,
                snapshot_first: true,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Remove".into(),
            destructive: true,
        };
        assert_eq!(
            remove_spec.equivalent_cli_command(true),
            "boreal remove org.mozilla.firefox --scope system --zap --snapshot-first"
        );

        let bp_spec = TxPreviewSpec {
            title: "Apply Blueprint".into(),
            subtitle: String::new(),
            action: TxActionKind::BlueprintApply {
                blueprint_name: "Dev".into(),
                file_hint: Some("/tmp/dev.yaml".into()),
                drift: BlueprintDrift::default(),
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Apply".into(),
            destructive: false,
        };
        assert_eq!(
            bp_spec.equivalent_cli_command(true),
            "boreal blueprint apply /tmp/dev.yaml"
        );
    }

    #[test]
    fn signed_bytes_and_section_counts_are_accurate() {
        assert_eq!(format_signed_bytes(0), "0 B");
        assert_eq!(format_signed_bytes(2048), "+2 KiB");
        assert_eq!(format_signed_bytes(-4096), "-4 KiB");

        let spec = TxPreviewSpec {
            title: "Test".into(),
            subtitle: String::new(),
            action: TxActionKind::Lane1Updates { items: Vec::new() },
            items: vec![
                TxDiffItem {
                    section: TxDiffSection::Installing,
                    name: "a".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: 100,
                },
                TxDiffItem {
                    section: TxDiffSection::Replacing,
                    name: "b".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: 0,
                },
                TxDiffItem {
                    section: TxDiffSection::Removing,
                    name: "c".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: -50,
                },
            ],
            total_download_bytes: 0,
            net_disk_delta_bytes: 50,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Run".into(),
            destructive: false,
        };
        assert_eq!(spec.section_counts(), (1, 1, 1));
    }
}
