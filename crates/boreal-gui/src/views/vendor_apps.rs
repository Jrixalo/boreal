// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Official vendor app catalogue (ChatGPT, Google Antigravity, ...).
//!
//! These apps are not available as Fedora RPMs or Flatpaks in the default catalog, so
//! Boreal lists them as clearly-labelled official vendor downloads:
//! - When the vendor publishes a Fedora RPM, Boreal downloads it from the vendor's
//!   official HTTPS server and opens the normal Sideload Inspector so signature,
//!   scripts, and Polkit approval are reviewed before installation.
//! - Other formats (for example Google Antigravity's `.tar.gz` archives or CLI
//!   installer) open the vendor's own download page/links or copy the official
//!   command to the clipboard; Boreal never bundles or executes vendor scripts.

use crate::state::{AppContext, format_bytes, trust_tier_badge};
use crate::views::widgets::{
    build_home_card, build_pill, jx_alert, jx_section_overline, plain_action_row, plain_pref_group,
    plain_toast, present_jx_dialog, row_icon,
};
use boreal_core::{AppKind, BorealPaths, HomeCardDto, TrustTier};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const EMBEDDED_VENDOR_APPS_JSON: &str = include_str!("../../../../data/vendor-apps.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorAppsFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub apps: Vec<VendorApp>,
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorApp {
    pub id: String,
    pub name: String,
    pub developer: String,
    pub summary: String,
    #[serde(default)]
    pub description: String,
    pub homepage: String,
    pub download_page: String,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default = "default_trust_tier")]
    pub trust_tier: u8,
    #[serde(default)]
    pub is_foss: bool,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub vendor_note: String,
    #[serde(default)]
    pub packages: Vec<VendorPackage>,
    #[serde(default)]
    pub links: Vec<VendorLink>,
    #[serde(default)]
    pub commands: Vec<VendorCommand>,
}

fn default_trust_tier() -> u8 {
    2
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorPackage {
    pub label: String,
    pub format: String,
    pub arch: String,
    pub url: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorLink {
    pub label: String,
    pub url: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorCommand {
    pub label: String,
    pub command: String,
    #[serde(default)]
    pub description: String,
}

/// Load validated vendor app definitions from XDG/system/dev data paths with an embedded fallback.
pub fn load_vendor_apps(paths: &BorealPaths) -> Vec<VendorApp> {
    let candidates = [
        paths.data_dir.join("vendor-apps.json"),
        PathBuf::from("/usr/share/boreal/vendor-apps.json"),
        PathBuf::from("data/vendor-apps.json"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/vendor-apps.json"),
    ];

    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_vendor_apps(&raw) {
            Ok(apps) => return apps,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "ignoring invalid vendor-apps.json");
            }
        }
    }

    parse_vendor_apps(EMBEDDED_VENDOR_APPS_JSON).unwrap_or_default()
}

fn parse_vendor_apps(raw: &str) -> Result<Vec<VendorApp>, String> {
    let parsed: VendorAppsFile = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if parsed.schema_version != 1 {
        return Err(format!(
            "unsupported vendor-apps schema_version {}",
            parsed.schema_version
        ));
    }
    validate_vendor_apps(&parsed.apps)?;
    Ok(parsed.apps)
}

fn validate_vendor_apps(apps: &[VendorApp]) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for app in apps {
        if app.id.trim().is_empty() || app.name.trim().is_empty() {
            return Err("vendor app requires non-empty id and name".into());
        }
        if !seen.insert(app.id.to_ascii_lowercase()) {
            return Err(format!("duplicate vendor app id '{}'", app.id));
        }
        for (label, url) in [
            ("homepage", app.homepage.as_str()),
            ("download_page", app.download_page.as_str()),
        ] {
            if !url.starts_with("https://") {
                return Err(format!("vendor app '{}' {label} must use HTTPS", app.id));
            }
        }
        for pkg in &app.packages {
            if !pkg.url.starts_with("https://") {
                return Err(format!(
                    "vendor app '{}' package '{}' must use HTTPS",
                    app.id, pkg.label
                ));
            }
            if !matches!(pkg.format.as_str(), "rpm") {
                return Err(format!(
                    "vendor app '{}' package '{}' has unsupported format '{}'",
                    app.id, pkg.label, pkg.format
                ));
            }
        }
        for link in &app.links {
            if !link.url.starts_with("https://") {
                return Err(format!(
                    "vendor app '{}' link '{}' must use HTTPS",
                    app.id, link.label
                ));
            }
        }
    }
    Ok(())
}

/// Build a storefront card for a vendor app, sharing the exact card styling of catalog apps.
pub fn vendor_home_card(app: &VendorApp) -> HomeCardDto {
    HomeCardDto {
        app_id: 0,
        canonical_id: app.id.clone(),
        app_kind: AppKind::Desktop,
        display_name: app.name.clone(),
        summary: app.summary.clone(),
        icon_local_path: None,
        icon_remote_url: None,
        accent_color_hex: app.accent_color.clone(),
        trust_tier: TrustTier::from_i64(app.trust_tier as i64),
        is_verified: app.trust_tier <= 2,
        is_foss: app.is_foss,
        primary_source: "Official Vendor".to_string(),
        source_count: 1,
        installed: false,
        categories: app.categories.clone(),
    }
}

/// Case-insensitive plain-language match used by the search results page so typing
/// "chatgpt", "openai", "codex", "antigravity", or "google" finds vendor apps.
pub fn matching_vendor_apps(apps: &[VendorApp], query: &str) -> Vec<VendorApp> {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() || query.contains(':') {
        return Vec::new();
    }
    let tokens: Vec<&str> = query.split_whitespace().filter(|t| t.len() >= 2).collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    apps.iter()
        .filter(|app| {
            let mut haystack = String::new();
            for part in [
                app.id.as_str(),
                app.name.as_str(),
                app.developer.as_str(),
                app.summary.as_str(),
                app.description.as_str(),
                app.license.as_str(),
            ] {
                haystack.push_str(part);
                haystack.push(' ');
            }
            for tag in &app.tags {
                haystack.push_str(tag);
                haystack.push(' ');
            }
            for category in &app.categories {
                haystack.push_str(category);
                haystack.push(' ');
            }
            let haystack = haystack.to_ascii_lowercase();
            let compact = haystack.replace([' ', '-', '_', '.'], "");
            tokens
                .iter()
                .all(|token| haystack.contains(token) || compact.contains(token))
        })
        .cloned()
        .collect()
}

pub fn find_vendor_app(ctx: &Rc<AppContext>, canonical_id: &str) -> Option<VendorApp> {
    ctx.vendor_apps()
        .iter()
        .find(|app| app.id.eq_ignore_ascii_case(canonical_id))
        .cloned()
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn arch_matches(package_arch: &str) -> bool {
    let host = host_arch();
    let arch = package_arch.trim().to_ascii_lowercase();
    match host {
        "x86_64" => matches!(arch.as_str(), "x86_64" | "amd64" | "x64"),
        "aarch64" => matches!(arch.as_str(), "aarch64" | "arm64"),
        other => arch == other,
    }
}

fn open_uri(uri: &str, toast_overlay: &adw::ToastOverlay) {
    if !uri.starts_with("https://") {
        toast_overlay.add_toast(plain_toast("Refused a non-HTTPS link"));
        return;
    }
    if let Err(err) = gio::AppInfo::launch_default_for_uri(uri, None::<&gio::AppLaunchContext>) {
        toast_overlay.add_toast(plain_toast(&format!("Could not open browser: {err}")));
    }
}

/// Open the friendly vendor details dialog for a vendor app card.
pub fn open_vendor_dialog(ctx: &Rc<AppContext>, app: VendorApp) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    body.append(&jx_section_overline("OFFICIAL VENDOR DOWNLOAD"));

    let primary_pkg = app
        .packages
        .iter()
        .find(|pkg| pkg.format == "rpm" && arch_matches(&pkg.arch))
        .cloned();

    let hero = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(14)
        .css_classes(["jx-panel"])
        .build();
    hero.append(
        &gtk4::Image::builder()
            .icon_name(crate::icons::vendor_app_icon_name(&app.id))
            .pixel_size(42)
            .valign(gtk4::Align::Center)
            .build(),
    );
    let hero_text = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    hero_text.append(
        &gtk4::Label::builder()
            .label(&app.name)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-2"])
            .build(),
    );
    let license = app.license.trim();
    let license_txt = if app.is_foss {
        if license.is_empty() {
            "Open Source".to_string()
        } else {
            format!("Open Source · {license}")
        }
    } else if license.is_empty() || license.eq_ignore_ascii_case("proprietary") {
        "Proprietary".to_string()
    } else {
        format!("Proprietary · {license}")
    };
    hero_text.append(
        &gtk4::Label::builder()
            .label(format!("{} · {}", app.developer, license_txt))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    let pills = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .margin_top(4)
        .build();
    pills.append(&build_pill("Official Vendor", "pill-tier2", None));
    let (tier_txt, tier_css, _) = trust_tier_badge(TrustTier::from_i64(app.trust_tier as i64));
    pills.append(&build_pill(tier_txt, tier_css, None));
    hero_text.append(&pills);
    hero.append(&hero_text);
    body.append(&hero);

    if !app.summary.trim().is_empty() {
        body.append(
            &gtk4::Label::builder()
                .label(&app.summary)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["title-4"])
                .build(),
        );
    }
    if !app.description.trim().is_empty() {
        body.append(
            &gtk4::Label::builder()
                .label(&app.description)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }
    if !app.vendor_note.trim().is_empty() {
        body.append(&jx_alert(
            "info",
            "boreal-info-symbolic",
            "Official Vendor Download",
            Some(&app.vendor_note),
        ));
    }

    let dialog_slot: Rc<RefCell<Option<adw::Dialog>>> = Rc::new(RefCell::new(None));
    let toast_slot: Rc<RefCell<Option<adw::ToastOverlay>>> = Rc::new(RefCell::new(None));

    // Installable official vendor packages (currently Fedora RPMs).
    if !app.packages.is_empty() {
        let grp = plain_pref_group(
            "Install with Boreal",
            Some(
                "Downloaded directly from the vendor's official HTTPS server and reviewed in Boreal's Sideload Inspector before install",
            ),
        );
        let matching: Vec<&VendorPackage> = app
            .packages
            .iter()
            .filter(|pkg| arch_matches(&pkg.arch))
            .collect();
        if matching.is_empty() {
            let row = plain_action_row(
                "No automatic installer for this architecture",
                Some(&format!(
                    "This vendor package is for {}, while this system is {}. Use the official download page instead.",
                    app.packages
                        .iter()
                        .map(|p| p.arch.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    host_arch()
                )),
            );
            row_icon(&row, "boreal-warning-symbolic");
            grp.add(&row);
        } else {
            for pkg in matching {
                let size_txt = pkg
                    .size_bytes
                    .map(|b| format!(" · ~{}", format_bytes(b)))
                    .unwrap_or_default();
                let row = plain_action_row(
                    &pkg.label,
                    Some(&format!(
                        "Official {}{} download · verified signature & scripts shown before install",
                        pkg.format.to_uppercase(),
                        size_txt
                    )),
                );
                row_icon(&row, "boreal-install-symbolic");
                row.set_activatable(false);
                grp.add(&row);
            }
        }
        body.append(&grp);
    }

    // Direct official download links (tar.gz archives, docs pages, ...).
    if !app.links.is_empty() {
        let grp = plain_pref_group(
            "Official Downloads",
            Some("Opens the vendor's own HTTPS link or download page in your browser"),
        );
        for link in &app.links {
            let row = plain_action_row(
                &link.label,
                if link.description.trim().is_empty() {
                    None
                } else {
                    Some(link.description.as_str())
                },
            );
            row_icon(&row, "boreal-globe-symbolic");
            let btn = gtk4::Button::builder()
                .label("Open")
                .valign(gtk4::Align::Center)
                .build();
            btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Open official vendor download {}",
                link.label
            ))]);
            {
                let url_c = link.url.clone();
                let toast_slot_c = Rc::clone(&toast_slot);
                btn.connect_clicked(move |_| {
                    if let Some(overlay) = toast_slot_c.borrow().as_ref() {
                        open_uri(&url_c, overlay);
                    }
                });
            }
            row.add_suffix(&btn);
            grp.add(&row);
        }
        body.append(&grp);
    }

    // Commands the vendor publishes (copy-only; Boreal never runs them automatically).
    if !app.commands.is_empty() {
        let grp = plain_pref_group(
            "Official Commands",
            Some("Copy a vendor-published command to run in your own terminal after reviewing it"),
        );
        for cmd in &app.commands {
            let subtitle = if cmd.description.trim().is_empty() {
                cmd.command.clone()
            } else {
                format!("{} — {}", cmd.command, cmd.description)
            };
            let row = plain_action_row(&cmd.label, Some(&subtitle));
            row_icon(&row, "boreal-terminal-symbolic");
            let btn = gtk4::Button::builder()
                .label("Copy")
                .valign(gtk4::Align::Center)
                .tooltip_text("Copy command to clipboard")
                .build();
            btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Copy command for {}",
                cmd.label
            ))]);
            {
                let command_c = cmd.command.clone();
                let overlay_slot_c = Rc::clone(&toast_slot);
                btn.connect_clicked(move |button| {
                    button.clipboard().set_text(&command_c);
                    if let Some(overlay) = overlay_slot_c.borrow().as_ref() {
                        overlay.add_toast(plain_toast("Copied command to clipboard"));
                    }
                });
            }
            row.add_suffix(&btn);
            grp.add(&row);
        }
        body.append(&grp);
    }

    // Bottom bar: always-visible primary action + official page + close.
    let bottom = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .halign(gtk4::Align::End)
        .build();
    if let Some(ref pkg) = primary_pkg {
        let size_txt = pkg
            .size_bytes
            .map(|b| format!(" ({})", format_bytes(b)))
            .unwrap_or_default();
        let install_btn = gtk4::Button::builder()
            .label(format!("Download & Install{size_txt}"))
            .tooltip_text("Download the official vendor RPM and review it in Boreal's installer")
            .css_classes(["suggested-action"])
            .build();
        install_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Download and install {} from the official vendor",
            app.name
        ))]);
        {
            let ctx_c = Rc::clone(ctx);
            let app_c = app.clone();
            let pkg_c = pkg.clone();
            let slot_c = Rc::clone(&dialog_slot);
            install_btn.connect_clicked(move |_| {
                if let Some(d) = slot_c.borrow().as_ref() {
                    d.close();
                }
                download_and_install_rpm(&ctx_c, &app_c, &pkg_c);
            });
        }
        bottom.append(&install_btn);
    }
    let official_btn = gtk4::Button::builder()
        .label("Open Official Page")
        .tooltip_text("Open the vendor's official page in your browser")
        .build();
    if primary_pkg.is_none() {
        official_btn.add_css_class("suggested-action");
    }
    {
        let url_c = app.download_page.clone();
        let toast_slot_c = Rc::clone(&toast_slot);
        official_btn.connect_clicked(move |_| {
            if let Some(overlay) = toast_slot_c.borrow().as_ref() {
                open_uri(&url_c, overlay);
            }
        });
    }
    let close_btn = gtk4::Button::builder().label("Close").build();
    {
        let slot_c = Rc::clone(&dialog_slot);
        close_btn.connect_clicked(move |_| {
            if let Some(d) = slot_c.borrow().as_ref() {
                d.close();
            }
        });
    }
    bottom.append(&official_btn);
    bottom.append(&close_btn);

    let close_focus = close_btn.clone();
    let (dialog, toast_overlay) = present_jx_dialog(
        ctx,
        &format!("{} — Official Vendor", app.name),
        600,
        520,
        &body,
        Some(&bottom),
    );
    close_focus.grab_focus();
    *dialog_slot.borrow_mut() = Some(dialog);
    *toast_slot.borrow_mut() = Some(toast_overlay);
}

fn download_and_install_rpm(ctx: &Rc<AppContext>, app: &VendorApp, pkg: &VendorPackage) {
    if pkg.format != "rpm" || !pkg.url.starts_with("https://") {
        ctx.toast("Unsupported vendor download");
        return;
    }
    let filename = if pkg.filename.trim().is_empty()
        || pkg.filename.contains('/')
        || !pkg.filename.ends_with(".rpm")
    {
        "vendor-package.rpm".to_string()
    } else {
        pkg.filename.clone()
    };
    let downloads_dir = ctx.paths.cache_dir.join("downloads");
    if let Err(err) = std::fs::create_dir_all(&downloads_dir) {
        ctx.toast(&format!("Could not create download cache: {err}"));
        return;
    }
    let dest = downloads_dir.join(&filename);
    let part = downloads_dir.join(format!("{filename}.part"));
    let app_name = app.name.clone();
    let url = pkg.url.clone();
    let activity_id = ctx.start_activity(format!("Downloading {app_name}"), "vendor");
    ctx.update_activity(
        activity_id,
        "Connecting to official vendor server…",
        0.0,
        None,
    );

    let downloaded = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(pkg.size_bytes.unwrap_or(0)));
    let done = Rc::new(Cell::new(false));

    {
        let ctx_poll = Rc::clone(ctx);
        let done_poll = Rc::clone(&done);
        let downloaded_poll = Arc::clone(&downloaded);
        let total_poll = Arc::clone(&total);
        let app_name_poll = app_name.clone();
        glib::timeout_add_local(Duration::from_millis(250), move || {
            if done_poll.get() {
                return glib::ControlFlow::Break;
            }
            let bytes = downloaded_poll.load(Ordering::Relaxed);
            let total_bytes = total_poll.load(Ordering::Relaxed);
            let fraction = if total_bytes > 0 {
                (bytes as f64 / total_bytes as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ctx_poll.update_activity(
                activity_id,
                &format!(
                    "Downloading {} · {} / {}",
                    app_name_poll,
                    format_bytes(bytes),
                    format_bytes(total_bytes)
                ),
                fraction,
                None,
            );
            glib::ControlFlow::Continue
        });
    }

    let ctx_cb = Rc::clone(ctx);
    let done_cb = Rc::clone(&done);
    let downloaded_cb = Arc::clone(&downloaded);
    let total_cb = Arc::clone(&total);
    let app_name_cb = app_name.clone();
    ctx.spawn_bg(
        async move { download_to_file(&url, &part, &dest, &downloaded_cb, &total_cb).await },
        move |res: Result<PathBuf, String>| {
            done_cb.set(true);
            match res {
                Ok(path) => {
                    ctx_cb.finish_activity(activity_id, true, &format!("Downloaded {app_name_cb}"));
                    ctx_cb.toast(&format!(
                        "Downloaded {app_name_cb} — opening Boreal's verified installer"
                    ));
                    crate::views::power::open_sideload_inspector(
                        &ctx_cb,
                        path,
                        crate::perf::SideloadKind::Rpm,
                    );
                }
                Err(err) => {
                    ctx_cb.finish_activity(activity_id, false, "Download failed");
                    ctx_cb.toast(&format!("Could not download {app_name_cb}: {err}"));
                }
            }
        },
    );
}

async fn download_to_file(
    url: &str,
    part: &Path,
    dest: &Path,
    downloaded: &Arc<AtomicU64>,
    total: &Arc<AtomicU64>,
) -> Result<PathBuf, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("Boreal/{} (Fedora)", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(3600))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "vendor server returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if let Some(len) = response.content_length() {
        total.store(len, Ordering::Relaxed);
    }
    let mut file = tokio::fs::File::create(part)
        .await
        .map_err(|e| format!("cannot create cache file: {e}"))?;
    let mut written = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("download interrupted: {e}"))?
    {
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(|e| format!("write error: {e}"))?;
        written += chunk.len() as u64;
        downloaded.store(written, Ordering::Relaxed);
    }
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| format!("flush error: {e}"))?;
    drop(file);
    tokio::fs::rename(part, dest)
        .await
        .map_err(|e| format!("could not finalize download: {e}"))?;
    Ok(dest.to_path_buf())
}

/// Build a vendor card button for the search results page (clicking opens the vendor dialog).
pub fn build_vendor_search_card(ctx: &Rc<AppContext>, app: &VendorApp) -> gtk4::Button {
    let ctx_c = Rc::clone(ctx);
    let app_c = app.clone();
    build_home_card(ctx, &vendor_home_card(app), move |_| {
        open_vendor_dialog(&ctx_c, app_c.clone());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_apps_manifest_loads_and_validates() {
        let apps = parse_vendor_apps(EMBEDDED_VENDOR_APPS_JSON).expect("vendor apps parse");
        assert!(apps.iter().any(|a| a.id == "com.openai.ChatGPT"));
        assert!(apps.iter().any(|a| a.id == "com.google.Antigravity"));
        let chatgpt = apps.iter().find(|a| a.id == "com.openai.ChatGPT").unwrap();
        assert_eq!(chatgpt.packages.len(), 1);
        assert_eq!(chatgpt.packages[0].format, "rpm");
        assert!(chatgpt.packages[0].url.ends_with("chatgpt.x86_64.rpm"));
        let antigravity = apps
            .iter()
            .find(|a| a.id == "com.google.Antigravity")
            .unwrap();
        assert!(antigravity.links.iter().any(|l| l.url.ends_with(".tar.gz")));
        assert!(
            antigravity
                .commands
                .iter()
                .any(|c| c.command.contains("install.sh"))
        );
    }

    #[test]
    fn vendor_apps_reject_insecure_urls_and_duplicates() {
        let insecure = r#"{"schema_version":1,"apps":[{"id":"a.b","name":"A","developer":"X","summary":"S","homepage":"http://example.com","download_page":"https://example.com"}]}"#;
        assert!(parse_vendor_apps(insecure).is_err());

        let duplicate = r#"{"schema_version":1,"apps":[
            {"id":"a.b","name":"A","developer":"X","summary":"S","homepage":"https://example.com","download_page":"https://example.com"},
            {"id":"a.b","name":"B","developer":"X","summary":"S","homepage":"https://example.com","download_page":"https://example.com"}
        ]}"#;
        assert!(parse_vendor_apps(duplicate).is_err());
    }

    #[test]
    fn vendor_search_matches_names_developers_and_tags() {
        let apps = parse_vendor_apps(EMBEDDED_VENDOR_APPS_JSON).unwrap();
        assert!(
            matching_vendor_apps(&apps, "chatgpt")
                .iter()
                .any(|a| a.id == "com.openai.ChatGPT")
        );
        assert!(
            matching_vendor_apps(&apps, "openai")
                .iter()
                .any(|a| a.id == "com.openai.ChatGPT")
        );
        assert!(
            matching_vendor_apps(&apps, "antigravity")
                .iter()
                .any(|a| a.id == "com.google.Antigravity")
        );
        assert!(
            matching_vendor_apps(&apps, "google")
                .iter()
                .any(|a| a.id == "com.google.Antigravity")
        );
        assert!(matching_vendor_apps(&apps, "firefox").is_empty());
    }
}
