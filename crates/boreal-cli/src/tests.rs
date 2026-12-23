// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Unit and headless integration tests for `boreal-cli` & Ratatui TUI.

use crate::cli::*;
use crate::commands::{
    StoreStatusReport, UnifiedHistoryRow, cmd_migrate_with_backend, cmd_perms_with_backend,
    cmd_snapshot_with_backend, collect_live_blueprint_and_state_with_flatpak,
    collect_storage_audit, dispatch, evaluate_blueprint_yaml, format_info_binaries,
    format_waybar_payload, history_table_rows, hydrate_app_bundle, inspect_rpm_file,
    local_file_install_error, plan_remove_fallback_target, resolve_app_bundle,
    resolve_installed_pin_version, resolve_migration_endpoints, resolve_undo_history_id,
    update_check_exit_code,
};
use crate::format::*;
use crate::tui::{ActiveOverlay, AppState, TuiFilter, TuiTab, handle_key_event, render_frame};
use boreal_backends::{
    DuplicateRuntimeCost, FlatpakBackend, FlatpakPaths, InstalledFlatpakRef, OrphanedAppData,
    RepoDescriptor, TwoLanePlan, UpdateItem,
};
use boreal_core::blueprint::{BlueprintOrigin, LiveAppState, LiveSystemState, to_yaml};
use boreal_core::{
    AntiFeature, AppKind, AppRecord, BinaryRecord, Blueprint, BlueprintApp, BlueprintCliTool,
    BlueprintPermissions, BlueprintProfile, BorealPaths, CatalogBuilder, CatalogDb, HostMode,
    InstallScope, PackageRecord, PermissionEntry, SearchEngine, SourceKind, StateDb, TrustTier,
    TxRecord, TxState, UpdateLane, normalize_search_key, source_bits,
};
use clap::Parser;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    fn new(label: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "boreal-cli-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn buffer_to_string(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn seed_test_catalog(paths: &BorealPaths) -> CatalogDb {
    let mut builder = CatalogBuilder::begin(paths).expect("begin catalog");

    // 1. Firefox (multi-source: Flathub + Fedora OCI, verified FOSS, Wayland + portals)
    let ff_id = builder
        .insert_app(&AppRecord {
            app_id: 0,
            canonical_id: "org.mozilla.firefox".to_string(),
            app_kind: AppKind::Desktop,
            display_name: "Firefox".to_string(),
            name_norm: normalize_search_key("Firefox"),
            name_en: "Firefox".to_string(),
            summary: "Fast, Private & Safe Web Browser".to_string(),
            summary_en: "Fast, Private & Safe Web Browser".to_string(),
            description_md: Some("Mozilla Firefox open-source web browser.".to_string()),
            developer_name: Some("Mozilla".to_string()),
            homepage_url: Some("https://www.mozilla.org/firefox".to_string()),
            vcs_url: Some("https://hg.mozilla.org/mozilla-central".to_string()),
            bugtracker_url: None,
            license_spdx: Some("MPL-2.0".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("website".to_string()),
            verify_detail: Some("mozilla.org".to_string()),
            source_mask: source_bits::FLATPAK_FLATHUB | source_bits::FLATPAK_FEDORA_OCI,
            installed_mask: source_bits::FLATPAK_FEDORA_OCI,
            has_update: true,
            has_security_update: false,
            icon_local_path: Some("/usr/share/icons/firefox.png".to_string()),
            icon_remote_url: None,
            accent_color_hex: Some("#ff7139".to_string()),
            screenshots: Vec::new(),
            categories: vec!["Network".into(), "WebBrowser".into()],
            keywords: vec!["browser".into(), "web".into()],
            oars_rating_json: None,
            popularity_score: 100.0,
            desktop_id: Some("org.mozilla.firefox.desktop".to_string()),
            aliases: vec!["org.mozilla.Firefox".into()],
            updated_at: 1_760_000_000,
        })
        .expect("insert firefox");

    let ff_flathub_pkg = builder
        .insert_package(&PackageRecord {
            package_id: 0,
            app_id: ff_id,
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            pkg_name: "org.mozilla.firefox".to_string(),
            pkg_name_norm: "org.mozilla.firefox".to_string(),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: "app/org.mozilla.firefox/x86_64/stable".to_string(),
            is_installed: false,
            installed_evr: None,
            available_evr: Some("135.0".to_string()),
            has_update: false,
            install_reason: "available".to_string(),
            download_bytes: 95_000_000,
            install_bytes: 260_000_000,
            license_spdx: Some("MPL-2.0".to_string()),
            summary: "Firefox from Flathub".to_string(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: Some("org.freedesktop.Platform/x86_64/24.08".to_string()),
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        })
        .expect("insert flathub pkg");

    let ff_oci_pkg = builder
        .insert_package(&PackageRecord {
            package_id: 0,
            app_id: ff_id,
            source_kind: SourceKind::Flatpak,
            origin: "fedora".to_string(),
            pkg_name: "org.mozilla.Firefox".to_string(),
            pkg_name_norm: "org.mozilla.firefox".to_string(),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: "app/org.mozilla.Firefox/x86_64/stable".to_string(),
            is_installed: true,
            installed_evr: Some("134.0".to_string()),
            available_evr: Some("135.0".to_string()),
            has_update: true,
            install_reason: "user".to_string(),
            download_bytes: 90_000_000,
            install_bytes: 240_000_000,
            license_spdx: Some("MPL-2.0".to_string()),
            summary: "Firefox from Fedora OCI".to_string(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: Some("org.fedoraproject.Platform/x86_64/f45".to_string()),
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        })
        .expect("insert fedora oci pkg");

    // Duplicate binaries across the two Firefox packages: `info` must only show each once.
    builder
        .insert_binary(&BinaryRecord {
            bin_name: "firefox".to_string(),
            full_path: "/usr/bin/firefox".to_string(),
            package_id: ff_flathub_pkg,
            app_id: ff_id,
            is_primary: false,
        })
        .expect("insert firefox binary");
    builder
        .insert_binary(&BinaryRecord {
            bin_name: "firefox".to_string(),
            full_path: "/usr/bin/firefox".to_string(),
            package_id: ff_oci_pkg,
            app_id: ff_id,
            is_primary: true,
        })
        .expect("insert duplicate firefox binary");
    builder
        .insert_binary(&BinaryRecord {
            bin_name: "firefox-bin".to_string(),
            full_path: "/usr/bin/firefox-bin".to_string(),
            package_id: ff_oci_pkg,
            app_id: ff_id,
            is_primary: false,
        })
        .expect("insert firefox-bin binary");

    builder
        .insert_permission(
            ff_id,
            Some(ff_flathub_pkg),
            &PermissionEntry {
                perm_category: "socket".to_string(),
                perm_target: "wayland".to_string(),
                access_mode: "allow".to_string(),
                risk_tier: "safe".to_string(),
                is_overridden: false,
                source: "static_manifest".to_string(),
            },
        )
        .expect("insert wayland perm");

    builder
        .insert_permission(
            ff_id,
            Some(ff_flathub_pkg),
            &PermissionEntry {
                perm_category: "portal".to_string(),
                perm_target: "org.freedesktop.portal.FileChooser".to_string(),
                access_mode: "allow".to_string(),
                risk_tier: "safe".to_string(),
                is_overridden: false,
                source: "portal_runtime".to_string(),
            },
        )
        .expect("insert portal perm");

    // 2. Ripgrep (curated CLI tool with `rg` binary, Fedora RPM)
    let rg_id = builder
        .insert_app(&AppRecord {
            app_id: 0,
            canonical_id: "cli:ripgrep".to_string(),
            app_kind: AppKind::CliCurated,
            display_name: "ripgrep".to_string(),
            name_norm: "ripgrep".to_string(),
            name_en: "ripgrep".to_string(),
            summary: "Line-oriented search tool that recursively searches directories".to_string(),
            summary_en: "Line-oriented search tool".to_string(),
            description_md: Some("Ultra-fast regex search CLI (`rg`).".to_string()),
            developer_name: Some("Andrew Gallant".to_string()),
            homepage_url: Some("https://github.com/BurntSushi/ripgrep".to_string()),
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("MIT".to_string()),
            is_foss: true,
            trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
            is_verified: true,
            verify_method: Some("fedora-official".to_string()),
            verify_detail: Some("Fedora Koji".to_string()),
            source_mask: source_bits::RPM_FEDORA | source_bits::HOMEBREW,
            installed_mask: source_bits::RPM_FEDORA,
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: vec!["Development".into(), "Utility".into()],
            keywords: vec!["grep".into(), "search".into(), "rg".into()],
            oars_rating_json: None,
            popularity_score: 90.0,
            desktop_id: None,
            aliases: vec!["ripgrep".into()],
            updated_at: 1_760_000_000,
        })
        .expect("insert ripgrep");

    let rg_pkg = builder
        .insert_package(&PackageRecord {
            package_id: 0,
            app_id: rg_id,
            source_kind: SourceKind::Rpm,
            origin: "fedora".to_string(),
            pkg_name: "ripgrep".to_string(),
            pkg_name_norm: "ripgrep".to_string(),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: String::new(),
            ref_string: "ripgrep-14.1.1-1.fc45.x86_64".to_string(),
            is_installed: true,
            installed_evr: Some("14.1.1-1.fc45".to_string()),
            available_evr: Some("14.1.1-1.fc45".to_string()),
            has_update: false,
            install_reason: "user".to_string(),
            download_bytes: 1_800_000,
            install_bytes: 5_200_000,
            license_spdx: Some("MIT".to_string()),
            summary: "Fast search tool".to_string(),
            homepage_url: None,
            source_rpm: Some("rust-ripgrep-14.1.1-1.fc45.src.rpm".to_string()),
            comps_group: None,
            flatpak_runtime: None,
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        })
        .expect("insert ripgrep pkg");

    builder
        .insert_binary(&BinaryRecord {
            bin_name: "rg".to_string(),
            full_path: "/usr/bin/rg".to_string(),
            package_id: rg_pkg,
            app_id: rg_id,
            is_primary: true,
        })
        .expect("insert rg binary");

    // 3. Obsidian (Tier 2 proprietary verified upstream with anti-feature)
    let obs_id = builder
        .insert_app(&AppRecord {
            app_id: 0,
            canonical_id: "md.obsidian.Obsidian".to_string(),
            app_kind: AppKind::Desktop,
            display_name: "Obsidian".to_string(),
            name_norm: "obsidian".to_string(),
            name_en: "Obsidian".to_string(),
            summary: "Markdown knowledge base".to_string(),
            summary_en: "Markdown knowledge base".to_string(),
            description_md: Some("Personal knowledge management app.".to_string()),
            developer_name: Some("Obsidian".to_string()),
            homepage_url: Some("https://obsidian.md".to_string()),
            vcs_url: None,
            bugtracker_url: None,
            license_spdx: Some("LicenseRef-proprietary".to_string()),
            is_foss: false,
            trust_tier: TrustTier::Tier2VerifiedUpstreamBinary,
            is_verified: true,
            verify_method: Some("website".to_string()),
            verify_detail: Some("obsidian.md".to_string()),
            source_mask: source_bits::FLATPAK_FLATHUB,
            installed_mask: 0,
            has_update: false,
            has_security_update: false,
            icon_local_path: None,
            icon_remote_url: None,
            accent_color_hex: None,
            screenshots: Vec::new(),
            categories: vec!["Office".into()],
            keywords: vec!["notes".into(), "markdown".into()],
            oars_rating_json: None,
            popularity_score: 75.0,
            desktop_id: Some("md.obsidian.Obsidian.desktop".to_string()),
            aliases: Vec::new(),
            updated_at: 1_760_000_000,
        })
        .expect("insert obsidian");

    builder
        .insert_package(&PackageRecord {
            package_id: 0,
            app_id: obs_id,
            source_kind: SourceKind::Flatpak,
            origin: "flathub".to_string(),
            pkg_name: "md.obsidian.Obsidian".to_string(),
            pkg_name_norm: "md.obsidian.obsidian".to_string(),
            arch: "x86_64".to_string(),
            scope: InstallScope::System,
            branch: "stable".to_string(),
            ref_string: "app/md.obsidian.Obsidian/x86_64/stable".to_string(),
            is_installed: false,
            installed_evr: None,
            available_evr: Some("1.8.0".to_string()),
            has_update: false,
            install_reason: "available".to_string(),
            download_bytes: 110_000_000,
            install_bytes: 280_000_000,
            license_spdx: Some("LicenseRef-proprietary".to_string()),
            summary: "Obsidian from Flathub".to_string(),
            homepage_url: None,
            source_rpm: None,
            comps_group: None,
            flatpak_runtime: Some("org.freedesktop.Platform/x86_64/24.08".to_string()),
            flatpak_eol: None,
            build_time: 0,
            install_time: 0,
            provenance_json: None,
        })
        .expect("insert obsidian flathub pkg");

    builder
        .insert_anti_feature(
            obs_id,
            None,
            &AntiFeature {
                code: "PROPRIETARY_LICENSE".to_string(),
                severity: "warn".to_string(),
                evidence_url: Some("https://obsidian.md/license".to_string()),
                detail: "Proprietary license".to_string(),
            },
            1_760_000_000,
        )
        .expect("insert obsidian af");

    builder.finish().expect("finish catalog");
    CatalogDb::open_current(paths).expect("open catalog")
}

// ============================================================================
// 1. Complete CLI Argument Parsing Tests (All 26 Subcommands)
// ============================================================================

#[test]
fn parses_all_cli_subcommands_and_global_flags() {
    use clap::CommandFactory;
    Cli::command().debug_assert();

    let cases: &[&[&str]] = &[
        &[
            "boreal",
            "--json",
            "--no-color",
            "search",
            "ripgrep",
            "--verified",
            "--strict-sandbox",
            "--wayland",
            "--foss",
            "--zero-af",
            "--installed",
            "--cli-only",
            "--include-libraries",
            "--source",
            "flathub",
            "--category",
            "Utility",
            "--limit",
            "15",
            "--format=rofi",
        ],
        &["boreal", "search", "bin:rg", "--format=fuzzel"],
        &["boreal", "search", "firefox", "--format=wofi"],
        &["boreal", "info", "rg"],
        &["boreal", "sources", "org.mozilla.firefox"],
        &["boreal", "trust", "org.mozilla.firefox"],
        &[
            "boreal",
            "--dry-run",
            "install",
            "ripgrep",
            "--source",
            "fedora",
            "--diff",
            "--allow-replace",
            "--no-recommends",
            "--atomic-layer",
            "--min-trust",
            "2",
        ],
        &[
            "boreal",
            "remove",
            "org.mozilla.firefox",
            "--zap",
            "--snapshot-first",
        ],
        &[
            "boreal",
            "--dry-run",
            "migrate",
            "org.mozilla.Firefox",
            "--to",
            "flathub",
            "--from",
            "fedora",
            "--scope",
            "system",
        ],
        &[
            "boreal",
            "sideload",
            "/tmp/demo.AppImage",
            "--sha256",
            "deadbeef",
        ],
        &[
            "boreal",
            "update",
            "--lane=instant",
            "--check",
            "--cve-only",
            "--diff",
        ],
        &["boreal", "update", "--lane=system"],
        &["boreal", "update", "--lane=all"],
        &["boreal", "pin", "org.mozilla.firefox", "135.0"],
        &["boreal", "pin", "ripgrep"],
        &["boreal", "unpin", "org.mozilla.firefox"],
        &["boreal", "skip", "org.mozilla.firefox", "136.0"],
        &["boreal", "soak", "org.mozilla.firefox", "5"],
        &["boreal", "perms", "list", "org.mozilla.firefox"],
        &[
            "boreal",
            "perms",
            "set",
            "org.mozilla.firefox",
            "--filesystem",
            "xdg-download",
            "--no-socket",
            "x11",
            "--env",
            "MOZ_ENABLE_WAYLAND=1",
        ],
        &["boreal", "perms", "reset", "org.mozilla.firefox"],
        &[
            "boreal",
            "snapshot",
            "create",
            "org.mozilla.firefox",
            "--note",
            "before-upgrade",
        ],
        &["boreal", "snapshot", "list", "org.mozilla.firefox"],
        &[
            "boreal",
            "snapshot",
            "restore",
            "org.mozilla.firefox",
            "12345-abcd",
        ],
        &[
            "boreal",
            "rollback",
            "org.mozilla.firefox",
            "--commit=abcdef123456",
        ],
        &["boreal", "rollback", "--os"],
        &["boreal", "storage"],
        &[
            "boreal",
            "--dry-run",
            "clean",
            "--unused-runtimes",
            "--orphans",
            "--cache",
        ],
        &["boreal", "history", "--limit=15"],
        &["boreal", "undo", "42"],
        &["boreal", "blueprint", "export", "/tmp/bp.yaml"],
        &["boreal", "blueprint", "diff", "/tmp/bp.yaml"],
        &["boreal", "--dry-run", "blueprint", "apply", "/tmp/bp.yaml"],
        &["boreal", "--yaml", "doctor"],
        &["boreal", "status", "--waybar-json"],
        &["boreal", "coexistence", "status"],
        &["boreal", "coexistence", "enable", "--desktop", "gnome"],
        &["boreal", "coexistence", "restore", "--desktop", "kde"],
        &["boreal", "sync", "--force", "--local-only", "--skip-rpm"],
        &["boreal", "legal"],
        &["boreal", "legal", "privacy"],
        &["boreal", "legal", "terms"],
        &["boreal", "legal", "disclaimer"],
        &["boreal", "legal", "trademarks"],
        &["boreal", "legal", "license"],
        &["boreal", "legal", "security"],
        &["boreal", "legal", "--list"],
        &["boreal", "license"],
        &["boreal", "licenses"],
        &["boreal", "licenses", "--search", "serde"],
        &[
            "boreal",
            "licenses",
            "--license",
            "MPL-2.0",
            "--kind",
            "direct",
        ],
        &["boreal", "licenses", "--show", "serde", "--json"],
        &["boreal", "privacy"],
        &["boreal", "privacy", "status"],
        &["boreal", "privacy", "status", "--json"],
        &["boreal", "github", "add", "Jrixalo/boreal"],
        &[
            "boreal",
            "github",
            "add",
            "https://github.com/Jrixalo/boreal",
        ],
        &["boreal", "github", "list"],
        &["boreal", "github", "list", "--json"],
        &["boreal", "github", "remove", "Jrixalo/boreal"],
        &["boreal", "github", "enable", "Jrixalo/boreal"],
        &["boreal", "github", "disable", "Jrixalo/boreal"],
        &["boreal", "tui", "--tab", "updates"],
    ];

    for argv in cases {
        let parsed = Cli::try_parse_from(*argv);
        assert!(
            parsed.is_ok(),
            "failed to parse {:?}: {:?}",
            argv,
            parsed.err()
        );
    }

    // Verify conflict between --json and --yaml fails with usage error
    assert!(Cli::try_parse_from(["boreal", "--json", "--yaml", "doctor"]).is_err());
}

// ============================================================================
// 2. Exit Codes (`10`, `11`, `12`, `13`) Tests
// ============================================================================

#[test]
fn update_check_emits_scriptable_exit_codes() {
    assert_eq!(BorealExitCode::Success.code(), 0);
    assert_eq!(BorealExitCode::Error.code(), 1);
    assert_eq!(BorealExitCode::Usage.code(), 2);
    assert_eq!(BorealExitCode::UpdatesAvailable.code(), 10);
    assert_eq!(BorealExitCode::RebootRequired.code(), 11);
    assert_eq!(BorealExitCode::BlueprintDrift.code(), 12);
    assert_eq!(BorealExitCode::TrustPolicyBlocked.code(), 13);

    // --check with updates -> 10
    assert_eq!(
        update_check_exit_code(true, 3, false),
        BorealExitCode::UpdatesAvailable
    );
    // --check with updates + reboot -> 10 (updates take priority for check)
    assert_eq!(
        update_check_exit_code(true, 2, true),
        BorealExitCode::UpdatesAvailable
    );
    // --check with 0 updates but reboot required -> 11
    assert_eq!(
        update_check_exit_code(true, 0, true),
        BorealExitCode::RebootRequired
    );
    // --check with 0 updates and clean -> 0
    assert_eq!(
        update_check_exit_code(true, 0, false),
        BorealExitCode::Success
    );
}

#[test]
fn blueprint_export_diff_and_exit_code_12() {
    let bp = Blueprint {
        schema_version: 1,
        name: "Test Workstation".to_string(),
        profile: BlueprintProfile {
            os_mode: "mutable".to_string(),
            soak_days_non_security: 3,
            apply_security_cves_immediately: true,
            prefer_wayland_native: true,
        },
        repositories: BTreeMap::from([("flathub".to_string(), true)]),
        apps: vec![BlueprintApp {
            id: "org.mozilla.firefox".to_string(),
            source: "flathub".to_string(),
            scope: Some("system".to_string()),
            verify_tier_min: Some(1),
            pin_commit: None,
            permissions: BlueprintPermissions::default(),
            addons: Vec::new(),
        }],
        cli_tools: vec![BlueprintCliTool {
            name: "ripgrep".to_string(),
            atomic_backend: Some("homebrew".to_string()),
        }],
        appimages: Vec::new(),
    };

    let yaml = to_yaml(&bp).expect("serialize canonical YAML");
    assert!(yaml.contains("org.mozilla.firefox"));
    assert!(yaml.contains("ripgrep"));

    // Drifted live system (empty) -> not converged -> exit 12
    let empty_live = LiveSystemState::default();
    let (_, drift, _) =
        evaluate_blueprint_yaml(&yaml, &empty_live, BlueprintOrigin::LocalFile).expect("diff");
    assert!(!drift.is_converged());
    assert_eq!(drift.missing_apps.len(), 1);
    assert_eq!(drift.missing_cli_tools.len(), 1);

    // Converged live system -> converged -> exit 0
    let mut converged_live = LiveSystemState::default();
    converged_live.enabled_repos.insert("flathub".into(), true);
    converged_live.installed_cli_tools.insert("ripgrep".into());
    converged_live.installed_apps.insert(
        "org.mozilla.firefox".into(),
        LiveAppState {
            canonical_id: "org.mozilla.firefox".into(),
            source: "flathub".into(),
            scope: Some("system".into()),
            trust_tier: Some(TrustTier::Tier1OfficialOrVerifiedFoss),
            installed_commit: None,
            permissions: BlueprintPermissions::default(),
            addons: Vec::new(),
        },
    );
    let (_, clean_drift, _) =
        evaluate_blueprint_yaml(&yaml, &converged_live, BlueprintOrigin::LocalFile)
            .expect("clean diff");
    assert!(clean_drift.is_converged());
}

#[tokio::test]
async fn end_to_end_cli_blueprint_diff_pins_and_sideload_exit_codes() {
    let tmp = TestTempDir::new("e2e-cli");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_test_catalog(&paths);

    // 1. `pin`, `skip`, `soak`, `unpin` persist directly in StateDb::user_pins!
    let pin_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "pin",
        "org.mozilla.firefox",
        "135.0",
    ]);
    assert_eq!(dispatch(&pin_cli).await.unwrap(), BorealExitCode::Success);

    let skip_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "skip",
        "org.mozilla.firefox",
        "136.0",
    ]);
    assert_eq!(dispatch(&skip_cli).await.unwrap(), BorealExitCode::Success);

    let soak_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "soak",
        "org.mozilla.firefox",
        "5",
    ]);
    assert_eq!(dispatch(&soak_cli).await.unwrap(), BorealExitCode::Success);

    let state = StateDb::open(&paths).unwrap();
    assert_eq!(
        state
            .get_user_pin("app", "org.mozilla.firefox", "pin_version")
            .unwrap()
            .unwrap()
            .pref_value,
        "135.0"
    );
    assert_eq!(
        state
            .get_user_pin("app", "org.mozilla.firefox", "skip_update")
            .unwrap()
            .unwrap()
            .pref_value,
        "136.0"
    );
    assert_eq!(
        state
            .get_user_pin("app", "org.mozilla.firefox", "soak_days")
            .unwrap()
            .unwrap()
            .pref_value,
        "5"
    );

    let unpin_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "unpin",
        "org.mozilla.firefox",
    ]);
    assert_eq!(dispatch(&unpin_cli).await.unwrap(), BorealExitCode::Success);
    assert!(state.list_user_pins(None).unwrap().is_empty());

    // 2. `blueprint diff` returns exit code 12 when an undeclared/missing app causes drift!
    let bp_path = tmp.path.join("workstation.yaml");
    std::fs::write(
        &bp_path,
        "schema_version: 1\nname: Drift Test\napps:\n  - id: dev.example.NonExistentApp\n    source: flathub\n",
    )
    .unwrap();
    let diff_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--json",
        "blueprint",
        "diff",
        bp_path.to_str().unwrap(),
    ]);
    assert_eq!(
        dispatch(&diff_cli).await.unwrap(),
        BorealExitCode::BlueprintDrift
    );

    // 3. `sideload` with wrong --sha256 returns exit code 13 (TrustPolicyBlocked)!
    let dummy_rpm = tmp.path.join("sample.rpm");
    std::fs::write(&dummy_rpm, b"\xED\xAB\xEE\xDBdummy-rpm-payload").unwrap();
    let side_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "sideload",
        dummy_rpm.to_str().unwrap(),
        "--sha256",
        "0000000000000000000000000000000000000000000000000000000000000000",
    ]);
    assert_eq!(
        dispatch(&side_cli).await.unwrap(),
        BorealExitCode::TrustPolicyBlocked
    );

    // 4. `install --min-trust 1` blocks Tier 2 proprietary Obsidian with exit code 13!
    let trust_block_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "install",
        "md.obsidian.Obsidian",
        "--min-trust",
        "1",
    ]);
    assert_eq!(
        dispatch(&trust_block_cli).await.unwrap(),
        BorealExitCode::TrustPolicyBlocked
    );

    // 5. `search`, `info`, `sources`, `trust` resolve binary `rg` and canonical IDs cleanly!
    for argv in [
        vec![
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--no-color",
            "search",
            "rg",
        ],
        vec![
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--no-color",
            "info",
            "rg",
        ],
        vec![
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--no-color",
            "sources",
            "org.mozilla.firefox",
        ],
        vec![
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--no-color",
            "trust",
            "org.mozilla.firefox",
        ],
    ] {
        let c = Cli::parse_from(argv);
        assert_eq!(dispatch(&c).await.unwrap(), BorealExitCode::Success);
    }
}

#[tokio::test]
async fn pin_without_version_resolves_installed_version_and_rejects_uninstalled() {
    let tmp = TestTempDir::new("pin-resolve");
    let paths = BorealPaths::from_root(&tmp.path);
    let db = seed_test_catalog(&paths);

    // Installed package resolution skips uninstalled rows and returns the installed EVR.
    assert_eq!(
        resolve_installed_pin_version(&db, "org.mozilla.firefox").unwrap(),
        "134.0"
    );
    assert_eq!(
        resolve_installed_pin_version(&db, "ripgrep").unwrap(),
        "14.1.1-1.fc45"
    );
    let err = resolve_installed_pin_version(&db, "md.obsidian.Obsidian").unwrap_err();
    assert!(err.to_string().contains("not installed"), "{err}");

    // Dry-run resolves the version and emits JSON without writing state.
    let dry_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--json",
        "pin",
        "org.mozilla.firefox",
    ]);
    assert_eq!(dispatch(&dry_cli).await.unwrap(), BorealExitCode::Success);
    let state = StateDb::open(&paths).unwrap();
    assert!(
        state
            .get_user_pin("app", "org.mozilla.firefox", "pin_version")
            .unwrap()
            .is_none()
    );

    // Non-dry-run without VERSION persists the resolved installed EVR, not "installed".
    let pin_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "pin",
        "org.mozilla.firefox",
    ]);
    assert_eq!(dispatch(&pin_cli).await.unwrap(), BorealExitCode::Success);
    assert_eq!(
        state
            .get_user_pin("app", "org.mozilla.firefox", "pin_version")
            .unwrap()
            .unwrap()
            .pref_value,
        "134.0"
    );

    // Uninstalled app without VERSION fails and writes no pin.
    let missing_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "pin",
        "md.obsidian.Obsidian",
    ]);
    let err = dispatch(&missing_cli).await.unwrap_err();
    assert!(err.to_string().contains("not installed"), "{err}");
    assert!(
        state
            .get_user_pin("app", "md.obsidian.Obsidian", "pin_version")
            .unwrap()
            .is_none()
    );

    // Dry-run on an uninstalled app also errors.
    let dry_missing_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "pin",
        "md.obsidian.Obsidian",
    ]);
    assert!(dispatch(&dry_missing_cli).await.is_err());

    // Explicit VERSION still works for a non-installed app and is stored verbatim.
    let explicit_cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "pin",
        "md.obsidian.Obsidian",
        "1.8.0",
    ]);
    assert_eq!(
        dispatch(&explicit_cli).await.unwrap(),
        BorealExitCode::Success
    );
    assert_eq!(
        state
            .get_user_pin("app", "md.obsidian.Obsidian", "pin_version")
            .unwrap()
            .unwrap()
            .pref_value,
        "1.8.0"
    );
}

#[test]
fn info_lists_each_unique_binary_once_when_app_has_multiple_packages() {
    let tmp = TestTempDir::new("info-dedupe");
    let paths = BorealPaths::from_root(&tmp.path);
    let db = seed_test_catalog(&paths);

    let bundle = resolve_app_bundle(&db, "org.mozilla.firefox").unwrap();
    assert_eq!(bundle.binaries.len(), 2);
    assert_eq!(bundle.binaries[0].bin_name, "firefox");
    assert_eq!(bundle.binaries[0].full_path, "/usr/bin/firefox");
    assert_eq!(bundle.binaries[1].bin_name, "firefox-bin");
    assert_eq!(bundle.binaries[1].full_path, "/usr/bin/firefox-bin");

    let rendered =
        format_info_binaries(&bundle.binaries, &Palette::plain()).expect("binaries should render");
    assert_eq!(
        rendered,
        "firefox (/usr/bin/firefox), firefox-bin (/usr/bin/firefox-bin)"
    );
    assert_eq!(rendered.matches("firefox (/usr/bin/firefox)").count(), 1);
}

// ============================================================================
// 3. Launcher Formatters (`rofi`, `fuzzel`, `wofi`), Tables & `--waybar-json`
// ============================================================================

#[test]
fn formats_rofi_fuzzel_wofi_and_tables_cleanly() {
    let tmp = TestTempDir::new("formatters");
    let paths = BorealPaths::from_root(&tmp.path);
    let db = seed_test_catalog(&paths);
    let engine = SearchEngine::new();
    let hits = engine
        .search(
            &db,
            "",
            &boreal_core::SearchFilters {
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(hits.len() >= 3);

    let rofi = format_search_rofi(&hits);
    assert!(rofi.contains("Firefox [installed]"));
    assert!(rofi.contains("\0icon\x1f/usr/share/icons/firefox.png"));

    let fuzzel = format_search_fuzzel(&hits);
    assert!(fuzzel.contains("org.mozilla.firefox"));
    assert!(fuzzel.contains("\0icon\x1f/usr/share/icons/firefox.png"));

    let wofi = format_search_wofi(&hits);
    assert!(wofi.contains("img:/usr/share/icons/firefox.png:text:Firefox"));

    let plain = Palette::plain();
    let table = format_search_table(&hits, &plain);
    assert!(
        !table.contains("\x1b["),
        "plain palette must emit zero ANSI escapes"
    );
    assert!(table.contains("Firefox"));
    assert!(table.contains("ripgrep"));

    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KiB");
    assert_eq!(format_bytes(1024 * 1024 * 5), "5.0 MiB");
    assert_eq!(format_signed_bytes(-1024), "-1.0 KiB");
    assert_eq!(format_signed_bytes(1024), "+1.0 KiB");
}

#[test]
fn formats_waybar_json_across_all_status_classes() {
    let base = StoreStatusReport {
        host_mode: HostMode::MutableFedora,
        os_name: "Fedora Linux".to_string(),
        version_id: "45".to_string(),
        catalog_synced: true,
        apps_count: 1420,
        installed_apps_count: 42,
        updatable_apps_count: 0,
        security_updates_count: 0,
        reboot_required: false,
        staged_offline: false,
        active_transactions: 0,
    };

    let clean = format_waybar_payload(&base);
    assert_eq!(clean.class, "up-to-date");
    let parsed: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&clean).unwrap()).unwrap();
    assert!(parsed.get("text").is_some());
    assert!(parsed.get("tooltip").is_some());
    assert_eq!(parsed["class"], "up-to-date");

    let mut upd = base.clone();
    upd.updatable_apps_count = 7;
    assert_eq!(format_waybar_payload(&upd).class, "updates-available");

    let mut reboot = base.clone();
    reboot.reboot_required = true;
    assert_eq!(format_waybar_payload(&reboot).class, "reboot-required");

    let mut sec = base;
    sec.updatable_apps_count = 4;
    sec.security_updates_count = 2;
    assert_eq!(format_waybar_payload(&sec).class, "security-update");
}

// ============================================================================
// 4. Headless `ratatui::backend::TestBackend` Tests (All 7 Tabs + 3 Overlays)
// ============================================================================

#[test]
fn tui_renders_all_seven_tabs_and_overlays_with_test_backend() {
    let tmp = TestTempDir::new("tui");
    let paths = BorealPaths::from_root(&tmp.path);
    let db = seed_test_catalog(&paths);
    let engine = SearchEngine::new();

    let mut state = AppState {
        host_label: "Fedora Linux 45 · Mutable".to_string(),
        catalog_stats: db.catalog_stats().unwrap(),
        updates_plan: TwoLanePlan {
            lane1_live: vec![UpdateItem {
                canonical_id: "org.mozilla.firefox".into(),
                pkg_name: "org.mozilla.firefox".into(),
                arch: "x86_64".into(),
                source_kind: SourceKind::Flatpak,
                origin: "flathub".into(),
                scope: InstallScope::System,
                installed_evr: Some("134.0".into()),
                available_evr: "135.0".into(),
                download_bytes: 95_000_000,
                install_bytes: 260_000_000,
                is_security: true,
                advisory_ids: vec!["FEDORA-2026-0001".into()],
                requires_reboot_hint: false,
                provides_shared_libs: false,
                summary: "Security update for Firefox".into(),
                categories: Vec::new(),
            }],
            lane2_offline_reboot: vec![UpdateItem {
                canonical_id: "rpm:kernel-core".into(),
                pkg_name: "kernel-core".into(),
                arch: "x86_64".into(),
                source_kind: SourceKind::Rpm,
                origin: "updates".into(),
                scope: InstallScope::System,
                installed_evr: Some("6.14.1".into()),
                available_evr: "6.14.2".into(),
                download_bytes: 64_000_000,
                install_bytes: 120_000_000,
                is_security: true,
                advisory_ids: vec!["FEDORA-2026-0002".into()],
                requires_reboot_hint: true,
                provides_shared_libs: false,
                summary: "Linux kernel core".into(),
                categories: Vec::new(),
            }],
            rpm_lane: Some(UpdateLane::Lane2OfflineReboot),
            rpm_reboot_reasons: vec!["kernel-core: core OS/driver component".into()],
            staged_offline_pending: false,
            invalidation_warning: None,
            has_uefi_capsule: true,
            tpm2_luks_advisory: true,
        },
        history: vec![UnifiedHistoryRow {
            source: "dnf5".into(),
            id: "108".into(),
            timestamp: 1_760_000_000,
            status: "ok".into(),
            description: "dnf5 install ripgrep".into(),
            items_count: 1,
        }],
        blueprint_yaml:
            "schema_version: 1\nname: Fedora 45 Workstation\napps:\n  - id: org.mozilla.firefox\n"
                .into(),
        blueprint_app_count: 1,
        blueprint_cli_count: 1,
        blueprint_repo_count: 2,
        ..AppState::default()
    };
    state.storage.orphaned_var_app_count = 1;
    state.storage.orphaned_var_app_bytes = 12_582_912;
    state.storage.orphans.push(OrphanedAppData {
        app_id: "org.example.OldApp".into(),
        path: PathBuf::from("/home/user/.var/app/org.example.OldApp"),
        bytes: 12_582_912,
        file_count: 42,
        modified_at: 1_760_000_000,
    });
    state.storage.duplicate_runtimes_count = 1;
    state.storage.duplicate_runtimes_wasted_bytes = 900_000_000;
    state.storage.duplicate_runtimes.push(DuplicateRuntimeCost {
        runtime_id: "org.freedesktop.Platform".into(),
        arch: "x86_64".into(),
        branch: "24.08".into(),
        system_bytes: 900_000_000,
        user_bytes: 900_000_000,
        wasted_bytes: 900_000_000,
    });
    state.storage.total_reclaimable_bytes = 912_582_912;

    state.refresh_search(Some(&db), &engine);
    assert!(!state.results.is_empty());

    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).expect("create test terminal");

    // Verify all 7 tabs render cleanly with expected domain content
    let tab_assertions: &[(char, TuiTab, &str)] = &[
        ('1', TuiTab::Explore, "Firefox"),
        ('2', TuiTab::Installed, "Installed Apps"),
        ('3', TuiTab::Updates, "Two-Lane Updates"),
        ('4', TuiTab::CliDev, "ripgrep"),
        ('5', TuiTab::Storage, "org.example.OldApp"),
        ('6', TuiTab::History, "dnf5 install ripgrep"),
        ('7', TuiTab::Blueprints, "Live Canonical YAML Preview"),
    ];

    for &(key_ch, expected_tab, expected_text) in tab_assertions {
        assert!(!handle_key_event(
            &mut state,
            press(KeyCode::Char(key_ch)),
            Some(&db),
            &engine
        ));
        assert_eq!(state.active_tab, expected_tab);
        terminal
            .draw(|f| render_frame(f, &state))
            .expect("render tab");
        let rendered = buffer_to_string(&terminal);
        assert!(
            rendered.contains("Fedora Linux 45 · Mutable"),
            "header missing host mode on tab {:?}",
            expected_tab
        );
        assert!(
            rendered.contains(expected_text),
            "tab {:?} missing expected text '{}':\n{}",
            expected_tab,
            expected_text,
            rendered
        );
    }

    // Jump back to Explore, test `/` live search for `rg` -> finds ripgrep + Host Access card in `p` overlay!
    handle_key_event(&mut state, press(KeyCode::Char('1')), Some(&db), &engine);
    handle_key_event(&mut state, press(KeyCode::Char('/')), Some(&db), &engine);
    assert!(state.search_focused);
    handle_key_event(&mut state, press(KeyCode::Char('r')), Some(&db), &engine);
    handle_key_event(&mut state, press(KeyCode::Char('g')), Some(&db), &engine);
    handle_key_event(&mut state, press(KeyCode::Enter), Some(&db), &engine);
    assert!(!state.search_focused);
    assert_eq!(state.results[0].canonical_id, "cli:ripgrep");

    // Open Permissions overlay on RPM app -> Host Access Card!
    handle_key_event(&mut state, press(KeyCode::Char('p')), Some(&db), &engine);
    assert_eq!(state.overlay, ActiveOverlay::Permissions);
    terminal
        .draw(|f| render_frame(f, &state))
        .expect("render host access overlay");
    let perm_rpm_buf = buffer_to_string(&terminal);
    assert!(perm_rpm_buf.contains("HOST ACCESS CARD"));
    handle_key_event(&mut state, press(KeyCode::Esc), Some(&db), &engine);
    assert_eq!(state.overlay, ActiveOverlay::None);

    // Search for `firefox`, open Permissions overlay (Flatpak Portals vs Static) and Sources overlay (Migration Hint!)
    handle_key_event(&mut state, press(KeyCode::Esc), Some(&db), &engine); // clear query
    handle_key_event(&mut state, press(KeyCode::Char('/')), Some(&db), &engine);
    for ch in "firefox".chars() {
        handle_key_event(&mut state, press(KeyCode::Char(ch)), Some(&db), &engine);
    }
    handle_key_event(&mut state, press(KeyCode::Enter), Some(&db), &engine);
    assert_eq!(state.results[0].canonical_id, "org.mozilla.firefox");

    // `p` -> Flatpak Permissions Matrix overlay
    handle_key_event(&mut state, press(KeyCode::Char('p')), Some(&db), &engine);
    terminal
        .draw(|f| render_frame(f, &state))
        .expect("render flatpak perms overlay");
    let perm_fp_buf = buffer_to_string(&terminal);
    assert!(perm_fp_buf.contains("Dynamic XDG Portals"));
    assert!(perm_fp_buf.contains("org.freedesktop.portal.FileChooser"));
    handle_key_event(&mut state, press(KeyCode::Char('p')), Some(&db), &engine);
    assert_eq!(state.overlay, ActiveOverlay::None);

    // `s` -> Source Comparison overlay with Migration hint
    handle_key_event(&mut state, press(KeyCode::Char('s')), Some(&db), &engine);
    assert_eq!(state.overlay, ActiveOverlay::Sources);
    terminal
        .draw(|f| render_frame(f, &state))
        .expect("render sources overlay");
    let src_buf = buffer_to_string(&terminal);
    assert!(src_buf.contains("Source Comparison"));
    assert!(src_buf.contains("flathub"));
    assert!(src_buf.contains("boreal migrate org.mozilla.firefox --to flathub"));
    handle_key_event(&mut state, press(KeyCode::Esc), Some(&db), &engine);

    // `?` -> Keyboard Help overlay
    handle_key_event(&mut state, press(KeyCode::Char('?')), Some(&db), &engine);
    assert_eq!(state.overlay, ActiveOverlay::Help);
    terminal
        .draw(|f| render_frame(f, &state))
        .expect("render help overlay");
    let help_buf = buffer_to_string(&terminal);
    assert!(help_buf.contains("Boreal TUI Keyboard Shortcuts"));
    handle_key_event(&mut state, press(KeyCode::Esc), Some(&db), &engine);

    // `f` filter toggle cycling
    assert_eq!(state.filter_mode, TuiFilter::All);
    handle_key_event(&mut state, press(KeyCode::Char('f')), Some(&db), &engine);
    assert_eq!(state.filter_mode, TuiFilter::Verified);
    handle_key_event(&mut state, press(KeyCode::Char('f')), Some(&db), &engine);
    assert_eq!(state.filter_mode, TuiFilter::Foss);

    // `q` exits cleanly
    assert!(handle_key_event(
        &mut state,
        press(KeyCode::Char('q')),
        Some(&db),
        &engine
    ));

    // Also verify `resolve_app_bundle` & `hydrate_app_bundle` resolve binary name `rg` cleanly
    let resolved = resolve_app_bundle(&db, "rg").unwrap();
    assert_eq!(resolved.app.canonical_id, "cli:ripgrep");
    let rehydrated = hydrate_app_bundle(&db, resolved.app).unwrap();
    assert_eq!(rehydrated.binaries.len(), 1);
    assert_eq!(rehydrated.binaries[0].bin_name, "rg");
}

#[test]
fn overlay_provenance_distinguishes_curated_metadata_from_fedora_rpms() {
    use crate::sync::{CLI_OVERLAY_ORIGIN, overlay_provenance};

    // Overlay-only entry (no installed/matching RPM): curated metadata, not Fedora.
    let curated = overlay_provenance(None);
    assert_eq!(curated.origin, CLI_OVERLAY_ORIGIN);
    assert_eq!(curated.origin, "cli-overlay");
    assert_eq!(curated.trust_tier, TrustTier::Tier5UnverifiedLocal);
    assert!(!curated.is_verified);
    assert_eq!(curated.verify_method, None);
    assert_eq!(curated.verify_detail, None);

    // Real installed RPM from an official Fedora repo keeps Tier 1 Fedora provenance.
    let fedora = overlay_provenance(Some("fedora"));
    assert_eq!(fedora.origin, "fedora");
    assert_eq!(fedora.trust_tier, TrustTier::Tier1OfficialOrVerifiedFoss);
    assert!(fedora.is_verified);
    assert_eq!(fedora.verify_method.as_deref(), Some("fedora-official"));
    assert_eq!(fedora.verify_detail.as_deref(), Some("Fedora Koji"));

    let updates = overlay_provenance(Some("updates"));
    assert_eq!(updates.origin, "updates");
    assert_eq!(updates.trust_tier, TrustTier::Tier1OfficialOrVerifiedFoss);
    assert!(updates.is_verified);

    // Non-Fedora origins are never verified Fedora Koji packages.
    let copr = overlay_provenance(Some("copr:copr.fedorainfracloud.org:user:pkg"));
    assert_eq!(copr.origin, "copr:copr.fedorainfracloud.org:user:pkg");
    assert_eq!(copr.trust_tier, TrustTier::Tier4UnreviewedThirdParty);
    assert!(!copr.is_verified);
    assert_eq!(copr.verify_method, None);
    assert_eq!(copr.verify_detail, None);

    let third_party = overlay_provenance(Some("some-third-party-repo"));
    assert_eq!(third_party.origin, "some-third-party-repo");
    assert_eq!(third_party.trust_tier, TrustTier::Tier5UnverifiedLocal);
    assert!(!third_party.is_verified);
    assert_eq!(third_party.verify_method, None);
    assert_eq!(third_party.verify_detail, None);

    // RPM hit with an unknown repository id falls back to a non-Fedora placeholder.
    for blank in [Some(""), Some("   ")] {
        let fallback = overlay_provenance(blank);
        assert_eq!(fallback.origin, "local");
        assert_eq!(fallback.trust_tier, TrustTier::Tier5UnverifiedLocal);
        assert!(!fallback.is_verified);
        assert_eq!(fallback.verify_method, None);
        assert_eq!(fallback.verify_detail, None);
    }
}

// ============================================================================
// 5. Regression tests for install source/local-file, remove, perms/snapshot,
//    sideload RPM warnings and blueprint export filtering/permissions.
// ============================================================================

fn make_app_record(
    canonical_id: &str,
    display_name: &str,
    app_kind: AppKind,
    installed_mask: i64,
    source_mask: i64,
) -> AppRecord {
    AppRecord {
        app_id: 0,
        canonical_id: canonical_id.to_string(),
        app_kind,
        display_name: display_name.to_string(),
        name_norm: normalize_search_key(display_name),
        name_en: display_name.to_string(),
        summary: format!("{display_name} test application"),
        summary_en: format!("{display_name} test application"),
        description_md: None,
        developer_name: None,
        homepage_url: None,
        vcs_url: None,
        bugtracker_url: None,
        license_spdx: Some("MIT".to_string()),
        is_foss: true,
        trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
        is_verified: true,
        verify_method: None,
        verify_detail: None,
        source_mask,
        installed_mask,
        has_update: false,
        has_security_update: false,
        icon_local_path: None,
        icon_remote_url: None,
        accent_color_hex: None,
        screenshots: Vec::new(),
        categories: vec!["Utility".to_string()],
        keywords: vec![normalize_search_key(display_name)],
        oars_rating_json: None,
        popularity_score: 10.0,
        desktop_id: None,
        aliases: Vec::new(),
        updated_at: 1_760_000_000,
    }
}

fn make_pkg(
    app_id: i64,
    source_kind: SourceKind,
    origin: &str,
    pkg_name: &str,
    scope: InstallScope,
    is_installed: bool,
) -> PackageRecord {
    PackageRecord {
        package_id: 0,
        app_id,
        source_kind,
        origin: origin.to_string(),
        pkg_name: pkg_name.to_string(),
        pkg_name_norm: normalize_search_key(pkg_name),
        arch: "x86_64".to_string(),
        scope,
        branch: if source_kind == SourceKind::Flatpak {
            "stable".to_string()
        } else {
            String::new()
        },
        ref_string: pkg_name.to_string(),
        is_installed,
        installed_evr: is_installed.then(|| "1.0-1".to_string()),
        available_evr: Some("1.0-1".to_string()),
        has_update: false,
        install_reason: if is_installed {
            "user".to_string()
        } else {
            "available".to_string()
        },
        download_bytes: 1024,
        install_bytes: 2048,
        license_spdx: Some("MIT".to_string()),
        summary: format!("{pkg_name} package"),
        homepage_url: None,
        source_rpm: None,
        comps_group: None,
        flatpak_runtime: None,
        flatpak_eol: None,
        build_time: 0,
        install_time: 0,
        provenance_json: None,
    }
}

/// Seed catalog fixture covering blueprint export (#21/#22), remove (#24) and source lookup (#13).
fn seed_issue_catalog(paths: &BorealPaths) -> CatalogDb {
    let mut builder = CatalogBuilder::begin(paths).expect("begin issue catalog");

    // Flatpak runtime (must not appear under blueprint apps)
    let runtime_id = builder
        .insert_app(&make_app_record(
            "org.freedesktop.Platform",
            "Freedesktop Platform",
            AppKind::Runtime,
            source_bits::FLATPAK_FLATHUB,
            source_bits::FLATPAK_FLATHUB,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            runtime_id,
            SourceKind::Flatpak,
            "flathub",
            "org.freedesktop.Platform",
            InstallScope::System,
            true,
        ))
        .unwrap();

    // Flatpak addon (must not appear under blueprint apps)
    let addon_id = builder
        .insert_app(&make_app_record(
            "org.freedesktop.Platform.codecs-extra",
            "Platform Codecs",
            AppKind::Addon,
            source_bits::FLATPAK_FLATHUB,
            source_bits::FLATPAK_FLATHUB,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            addon_id,
            SourceKind::Flatpak,
            "flathub",
            "org.freedesktop.Platform.codecs-extra",
            InstallScope::System,
            true,
        ))
        .unwrap();

    // User-facing desktop app
    let mc_id = builder
        .insert_app(&make_app_record(
            "io.missioncenter.MissionCenter",
            "Mission Center",
            AppKind::Desktop,
            source_bits::FLATPAK_FLATHUB,
            source_bits::FLATPAK_FLATHUB,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            mc_id,
            SourceKind::Flatpak,
            "flathub",
            "io.missioncenter.MissionCenter",
            InstallScope::System,
            true,
        ))
        .unwrap();

    // Flatpak console app (in `apps`, never in `cli_tools` as homebrew)
    let vi_id = builder
        .insert_app(&make_app_record(
            "org.freedesktop.Platform.VulkanInfo",
            "VulkanInfo",
            AppKind::Console,
            source_bits::FLATPAK_FLATHUB,
            source_bits::FLATPAK_FLATHUB,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            vi_id,
            SourceKind::Flatpak,
            "flathub",
            "org.freedesktop.Platform.VulkanInfo",
            InstallScope::System,
            true,
        ))
        .unwrap();

    // Curated Fedora RPM CLI tool
    let rg_id = builder
        .insert_app(&make_app_record(
            "cli:ripgrep",
            "ripgrep",
            AppKind::CliCurated,
            source_bits::RPM_FEDORA,
            source_bits::RPM_FEDORA,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            rg_id,
            SourceKind::Rpm,
            "fedora",
            "ripgrep",
            InstallScope::System,
            true,
        ))
        .unwrap();

    // Host-managed CLI overlay tool + available Homebrew formula (bat)
    let bat_id = builder
        .insert_app(&make_app_record(
            "cli:bat",
            "bat",
            AppKind::CliCurated,
            source_bits::RPM_THIRDPARTY,
            source_bits::RPM_THIRDPARTY | source_bits::HOMEBREW,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            bat_id,
            SourceKind::Rpm,
            "cli-overlay",
            "bat",
            InstallScope::System,
            true,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            bat_id,
            SourceKind::Homebrew,
            "homebrew-core",
            "bat",
            InstallScope::User,
            false,
        ))
        .unwrap();

    // Non-installed Flatpak app (org.example.NotInstalledApp)
    let missing_id = builder
        .insert_app(&make_app_record(
            "org.example.NotInstalledApp",
            "Not Installed App",
            AppKind::Desktop,
            0,
            source_bits::FLATPAK_FLATHUB,
        ))
        .unwrap();
    builder
        .insert_package(&make_pkg(
            missing_id,
            SourceKind::Flatpak,
            "flathub",
            "org.example.NotInstalledApp",
            InstallScope::System,
            false,
        ))
        .unwrap();

    builder.finish().expect("finish issue catalog");
    CatalogDb::open_current(paths).expect("open issue catalog")
}

fn write_fake_flatpak_app(root: &std::path::Path, app_id: &str, metadata: &str) {
    let active = root
        .join("app")
        .join(app_id)
        .join("x86_64")
        .join("stable")
        .join("active");
    std::fs::create_dir_all(&active).unwrap();
    std::fs::write(active.join("metadata"), metadata).unwrap();
}

fn perm_app_metadata() -> &'static str {
    "[Application]\nname=PermApp\nruntime=org.freedesktop.Platform/x86_64/24.08\n\
     [Context]\nfilesystems=xdg-download;\nsockets=wayland;\n"
}

fn vulkan_info_metadata() -> &'static str {
    "[Application]\nname=VulkanInfo\nruntime=org.freedesktop.Platform/x86_64/24.08\n\
     [Context]\nsockets=wayland;\n"
}

fn extract_perms_args(cli: &Cli) -> &PermsArgs {
    match &cli.command {
        Command::Perms(args) => args,
        _ => panic!("expected perms command"),
    }
}

fn extract_snapshot_args(cli: &Cli) -> &SnapshotArgs {
    match &cli.command {
        Command::Snapshot(args) => args,
        _ => panic!("expected snapshot command"),
    }
}

#[tokio::test]
async fn install_source_mismatch_errors_and_never_falls_back() {
    let tmp = TestTempDir::new("install-source");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    // `bat` only has cli-overlay (rpm) and homebrew-core (homebrew), not `3p-rpm`.
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "bat",
        "--source",
        "3p-rpm",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("'bat' has no '3p-rpm' source"), "{err}");
    assert!(err.contains("cli-overlay"), "{err}");
    assert!(err.contains("homebrew-core"), "{err}");

    // Arbitrary bogus source on a Flatpak-only app is also rejected, not ignored.
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "io.missioncenter.MissionCenter",
        "--source",
        "bogus",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(
        err.contains("'io.missioncenter.MissionCenter' has no 'bogus' source"),
        "{err}"
    );
    assert!(err.contains("flathub"), "{err}");

    // Valid requested source still resolves and succeeds.
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "io.missioncenter.MissionCenter",
        "--source",
        "flathub",
    ]);
    assert_eq!(dispatch(&cli).await.unwrap(), BorealExitCode::Success);

    // Matching by source kind (`rpm`) resolves to the Fedora RPM package.
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "cli:ripgrep",
        "--source",
        "rpm",
    ]);
    assert_eq!(dispatch(&cli).await.unwrap(), BorealExitCode::Success);
}

#[tokio::test]
async fn install_rejects_local_package_file_paths() {
    let tmp = TestTempDir::new("install-local-file");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    let rpm_path = tmp.path.join("chatgpt-x86_64.rpm");
    std::fs::write(&rpm_path, b"\xED\xAB\xEE\xDBdummy-rpm").unwrap();
    let appimage_path = tmp.path.join("demo.AppImage");
    std::fs::write(&appimage_path, b"\x7fELF-dummy").unwrap();

    let candidates: Vec<String> = vec![
        rpm_path.display().to_string(),
        appimage_path.display().to_string(),
        "/tmp/boreal-missing-test/chatgpt-x86_64.rpm".to_string(),
        "./chatgpt-x86_64.rpm".to_string(),
        "missing.flatpakref".to_string(),
    ];
    for id in candidates {
        let cli = Cli::parse_from([
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--dry-run",
            "--no-color",
            "install",
            id.as_str(),
        ]);
        let err = dispatch(&cli).await.unwrap_err().to_string();
        assert!(err.contains("looks like a local file"), "{id}: {err}");
        assert!(err.contains("boreal sideload"), "{id}: {err}");
    }

    // Existing non-package file path is also treated as a local file.
    let plain_file = tmp.path.join("local-file");
    std::fs::write(&plain_file, b"data").unwrap();
    let err = local_file_install_error(plain_file.to_str().unwrap())
        .unwrap_or_else(|| panic!("plain local file path should be rejected"));
    assert!(err.contains("boreal sideload"), "{err}");

    // Normal app IDs and bare binary names are unaffected.
    assert!(local_file_install_error("org.mozilla.firefox").is_none());
    assert!(local_file_install_error("io.missioncenter.MissionCenter").is_none());
    assert!(local_file_install_error("ripgrep").is_none());
    assert!(local_file_install_error("bat").is_none());
}

#[test]
fn remove_non_installed_and_host_managed_targets_do_not_fall_back_to_dnf5() {
    let tmp = TestTempDir::new("remove-plan");
    let paths = BorealPaths::from_root(&tmp.path);
    let db = seed_issue_catalog(&paths);

    // Non-installed Flatpak catalog app -> clear "not installed" error (no dnf5).
    let missing = resolve_app_bundle(&db, "org.example.NotInstalledApp").unwrap();
    let err = plan_remove_fallback_target("org.example.NotInstalledApp", None, Some(&missing))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("'org.example.NotInstalledApp' is not installed"),
        "{err}"
    );
    assert!(!err.contains("RPM backend unavailable"), "{err}");

    // cli-overlay host-managed tool (`bat`) -> explain host package manager, never dnf5.
    let bat = resolve_app_bundle(&db, "bat").unwrap();
    let err = plan_remove_fallback_target("bat", None, Some(&bat))
        .unwrap_err()
        .to_string();
    assert!(err.contains("host package manager"), "{err}");
    assert!(err.contains("Boreal cannot remove"), "{err}");
    assert!(!err.contains("RPM backend unavailable"), "{err}");
    assert!(!err.contains("dnf5daemon"), "{err}");

    // Installed, dnf5-managed RPM -> returns the package name for the dnf5 path.
    let ripgrep = resolve_app_bundle(&db, "ripgrep").unwrap();
    assert_eq!(
        plan_remove_fallback_target("cli:ripgrep", None, Some(&ripgrep)).unwrap(),
        "ripgrep"
    );

    // Explicit `--source rpm` may target a raw RPM package name not found in the catalog.
    assert_eq!(
        plan_remove_fallback_target("some-raw-pkg", Some("rpm"), None).unwrap(),
        "some-raw-pkg"
    );
    // Without an explicit RPM source, an unknown target is reported as not installed.
    let err = plan_remove_fallback_target("ghost-app", None, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("'ghost-app' is not installed"), "{err}");
}

#[tokio::test]
async fn remove_dispatch_reports_not_installed_without_rpm_backend_error() {
    let tmp = TestTempDir::new("remove-dispatch");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "remove",
        "org.example.NotInstalledApp",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(
        err.contains("'org.example.NotInstalledApp' is not installed"),
        "{err}"
    );
    assert!(!err.contains("RPM backend unavailable"), "{err}");

    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "remove",
        "bat",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(err.contains("host package manager"), "{err}");
    assert!(!err.contains("RPM backend unavailable"), "{err}");
}

#[test]
fn perms_and_snapshot_reject_non_installed_apps_and_allow_installed_apps() {
    let tmp = TestTempDir::new("perms-installed-check");
    let fp_paths = FlatpakPaths::from_root(&tmp.path);
    let fp = FlatpakBackend::with_paths(fp_paths.clone());
    write_fake_flatpak_app(
        &fp_paths.user_root,
        "org.example.InstalledApp",
        perm_app_metadata(),
    );

    // Non-installed app: set (dry-run and real) rejected with the standard message.
    for argv in [
        vec![
            "boreal",
            "--dry-run",
            "perms",
            "set",
            "org.example.NotInstalled",
            "--no-filesystem",
            "host",
        ],
        vec![
            "boreal",
            "perms",
            "set",
            "org.example.NotInstalled",
            "--no-filesystem",
            "host",
        ],
        vec![
            "boreal",
            "--dry-run",
            "perms",
            "reset",
            "org.example.NotInstalled",
        ],
        vec!["boreal", "perms", "reset", "org.example.NotInstalled"],
        vec![
            "boreal",
            "--dry-run",
            "snapshot",
            "create",
            "org.example.NotInstalled",
        ],
    ] {
        let cli = Cli::parse_from(argv);
        let result = match &cli.command {
            Command::Perms(_) => {
                cmd_perms_with_backend(&cli, &Palette::plain(), extract_perms_args(&cli), &fp)
            }
            Command::Snapshot(_) => {
                cmd_snapshot_with_backend(&cli, &Palette::plain(), extract_snapshot_args(&cli), &fp)
            }
            _ => unreachable!(),
        };
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("Flatpak app 'org.example.NotInstalled' is not installed"),
            "{err}"
        );
    }
    assert!(
        !fp_paths
            .user_root
            .join("overrides/org.example.NotInstalled")
            .exists()
    );

    // Installed app: set writes the override, reset removes it, snapshot dry-run succeeds.
    let cli = Cli::parse_from([
        "boreal",
        "perms",
        "set",
        "org.example.InstalledApp",
        "--no-filesystem",
        "host",
    ]);
    assert_eq!(
        cmd_perms_with_backend(&cli, &Palette::plain(), extract_perms_args(&cli), &fp).unwrap(),
        BorealExitCode::Success
    );
    let override_path = fp_paths
        .user_root
        .join("overrides/org.example.InstalledApp");
    assert!(override_path.is_file());
    let content = std::fs::read_to_string(&override_path).unwrap();
    assert!(content.contains("!host"), "{content}");
    assert!(
        fp.get_effective_permissions("org.example.InstalledApp")
            .unwrap()
            .has_user_override
    );

    let cli = Cli::parse_from([
        "boreal",
        "--dry-run",
        "snapshot",
        "create",
        "org.example.InstalledApp",
    ]);
    assert_eq!(
        cmd_snapshot_with_backend(&cli, &Palette::plain(), extract_snapshot_args(&cli), &fp)
            .unwrap(),
        BorealExitCode::Success
    );

    let cli = Cli::parse_from(["boreal", "perms", "reset", "org.example.InstalledApp"]);
    assert_eq!(
        cmd_perms_with_backend(&cli, &Palette::plain(), extract_perms_args(&cli), &fp).unwrap(),
        BorealExitCode::Success
    );
    assert!(!override_path.exists());
}

#[tokio::test]
async fn blueprint_export_filters_non_user_apps_and_console_duplicates() {
    let tmp = TestTempDir::new("blueprint-filter");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    let fp_paths = FlatpakPaths::from_root(&tmp.path);
    write_fake_flatpak_app(
        &fp_paths.user_root,
        "org.freedesktop.Platform.VulkanInfo",
        vulkan_info_metadata(),
    );
    write_fake_flatpak_app(
        &fp_paths.user_root,
        "org.example.PermApp",
        perm_app_metadata(),
    );
    let fp = FlatpakBackend::with_paths(fp_paths);

    let (bp, live) =
        collect_live_blueprint_and_state_with_flatpak(&paths, Some("Filter Test"), &fp).await;

    let app_ids: Vec<&str> = bp.apps.iter().map(|a| a.id.as_str()).collect();
    assert!(
        !app_ids.contains(&"org.freedesktop.Platform"),
        "runtime leaked into apps: {app_ids:?}"
    );
    assert!(
        !app_ids.contains(&"org.freedesktop.Platform.codecs-extra"),
        "addon leaked into apps: {app_ids:?}"
    );
    assert!(
        app_ids.contains(&"io.missioncenter.MissionCenter"),
        "{app_ids:?}"
    );
    assert!(
        app_ids
            .iter()
            .filter(|id| **id == "org.freedesktop.Platform.VulkanInfo")
            .count()
            == 1,
        "console Flatpak should appear once in apps: {app_ids:?}"
    );
    assert!(
        !live.installed_apps.contains_key("org.freedesktop.Platform"),
        "runtime leaked into live state"
    );
    assert!(
        !live
            .installed_apps
            .contains_key("org.freedesktop.Platform.codecs-extra"),
        "addon leaked into live state"
    );

    // Flatpak console app must not be duplicated as a Homebrew CLI tool.
    let cli_names: Vec<&str> = bp.cli_tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        !cli_names.contains(&"org.freedesktop.Platform.VulkanInfo"),
        "Flatpak console app leaked into cli_tools: {cli_names:?}"
    );
    let ripgrep = bp
        .cli_tools
        .iter()
        .find(|t| t.name == "ripgrep")
        .expect("ripgrep CLI tool present");
    assert_eq!(
        ripgrep.atomic_backend, None,
        "Fedora RPM tool must not be labelled homebrew"
    );
    let bat = bp
        .cli_tools
        .iter()
        .find(|t| t.name == "bat")
        .expect("bat CLI tool present");
    assert_eq!(
        bat.atomic_backend, None,
        "host cli-overlay tool must not be labelled homebrew"
    );
}

#[tokio::test]
async fn blueprint_export_includes_effective_permissions_without_user_override() {
    let tmp = TestTempDir::new("blueprint-perms");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    let fp_paths = FlatpakPaths::from_root(&tmp.path);
    write_fake_flatpak_app(
        &fp_paths.user_root,
        "org.example.PermApp",
        perm_app_metadata(),
    );
    let fp = FlatpakBackend::with_paths(fp_paths);

    let eff = fp.get_effective_permissions("org.example.PermApp").unwrap();
    assert!(!eff.has_user_override, "fixture must have no user override");

    let (bp, live) =
        collect_live_blueprint_and_state_with_flatpak(&paths, Some("Perm Test"), &fp).await;

    let exported = bp
        .apps
        .iter()
        .find(|a| a.id == "org.example.PermApp")
        .expect("PermApp in exported blueprint");
    assert_eq!(
        exported.permissions.filesystems,
        vec!["xdg-download".to_string()]
    );
    assert_eq!(exported.permissions.sockets, vec!["wayland".to_string()]);

    let live_perm = &live
        .installed_apps
        .get("org.example.PermApp")
        .expect("PermApp in live state")
        .permissions;
    assert_eq!(live_perm.filesystems, exported.permissions.filesystems);
    assert_eq!(live_perm.sockets, exported.permissions.sockets);

    // Export -> diff roundtrip must converge instead of reporting permission drift.
    let yaml = to_yaml(&bp).expect("serialize blueprint");
    let (_, drift, _warnings) =
        evaluate_blueprint_yaml(&yaml, &live, BlueprintOrigin::LocalFile).expect("diff");
    assert!(
        drift.is_converged(),
        "exported blueprint should converge: {drift:?}"
    );
}

#[test]
fn migrate_validates_installed_app_target_remote_and_same_source() {
    let installed = |app_id: &str, origin: &str| InstalledFlatpakRef {
        app_id: app_id.to_string(),
        arch: "x86_64".to_string(),
        branch: "stable".to_string(),
        is_runtime: false,
        scope: InstallScope::User,
        origin: origin.to_string(),
        commit: "abc123".to_string(),
        runtime: None,
        sdk: None,
        command: None,
        eol: None,
        install_bytes: 0,
        metadata_path: PathBuf::from("/tmp/boreal-test/flatpak/metadata"),
    };
    let remote = |id: &str| RepoDescriptor {
        id: id.to_string(),
        name: id.to_string(),
        source_kind: SourceKind::Flatpak,
        scope: InstallScope::System,
        enabled: true,
        url: None,
        metalink: None,
        mirrorlist: None,
        gpgcheck: None,
        gpgkey: Vec::new(),
        file_path: None,
        is_official: false,
        is_oci: false,
        trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
        raw_options: BTreeMap::new(),
    };
    let remotes = vec![remote("flathub"), remote("fedora")];
    let refs = vec![installed("com.example.App", "flathub")];

    let err = resolve_migration_endpoints("org.gnome.Boxes", None, "flathub", &refs, &remotes)
        .unwrap_err()
        .to_string();
    assert!(err.contains("'org.gnome.Boxes' is not installed"), "{err}");

    let err = resolve_migration_endpoints(
        "com.example.App",
        None,
        "nonexistent-remote",
        &refs,
        &remotes,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("'nonexistent-remote' is not a configured Flatpak remote"),
        "{err}"
    );
    assert!(err.contains("available: fedora, flathub"), "{err}");

    let err = resolve_migration_endpoints("com.example.App", None, "flathub", &refs, &remotes)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("already installed from 'flathub'; nothing to migrate"),
        "{err}"
    );

    let err =
        resolve_migration_endpoints("com.example.App", Some("fedora"), "fedora", &refs, &remotes)
            .unwrap_err()
            .to_string();
    assert!(
        err.contains("installed from 'flathub', not 'fedora'"),
        "{err}"
    );

    assert!(
        resolve_migration_endpoints("COM.EXAMPLE.APP", None, "Flathub", &refs, &remotes).is_err()
    );
    let (app_id, from, scope) =
        resolve_migration_endpoints("com.example.App", None, "fedora", &refs, &remotes).unwrap();
    assert_eq!(app_id, "com.example.App");
    assert_eq!(from, "flathub");
    assert_eq!(scope, InstallScope::User);
}

#[tokio::test]
async fn migrate_plans_against_fake_flatpak_installation_and_rejects_noop() {
    let tmp = TestTempDir::new("migrate-endpoints");
    let fp_paths = FlatpakPaths::from_root(&tmp.path);
    write_fake_flatpak_app(
        &fp_paths.user_root,
        "org.example.Migratable",
        perm_app_metadata(),
    );
    // Record origin via repo/refs/remotes and configure two remotes.
    let ref_dir = fp_paths
        .user_root
        .join("repo/refs/remotes/flathub/app/org.example.Migratable/x86_64/stable");
    std::fs::create_dir_all(&ref_dir).unwrap();
    std::fs::write(ref_dir.join("abc123"), b"ref").unwrap();
    std::fs::create_dir_all(fp_paths.user_root.join("repo")).unwrap();
    std::fs::write(
        fp_paths.user_root.join("repo/config"),
        "[core]\nrepo_version=1\n\n[remote \"flathub\"]\nurl=https://dl.flathub.org/repo/\n\n[remote \"fedora\"]\nurl=oci+https://registry.fedoraproject.org\n",
    )
    .unwrap();
    let fp = FlatpakBackend::with_paths(fp_paths);
    let paths = BorealPaths::from_root(&tmp.path);

    let noop = Cli::parse_from([
        "boreal",
        "--dry-run",
        "--no-color",
        "migrate",
        "org.example.Migratable",
        "--to",
        "flathub",
    ]);
    let err = cmd_migrate_with_backend(
        &noop,
        &paths,
        &Palette::plain(),
        extract_migrate_args(&noop),
        &fp,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("already installed from 'flathub'; nothing to migrate"),
        "{err}"
    );

    let unknown_target = Cli::parse_from([
        "boreal",
        "--dry-run",
        "--no-color",
        "migrate",
        "org.example.Migratable",
        "--to",
        "nonexistent-remote",
    ]);
    let err = cmd_migrate_with_backend(
        &unknown_target,
        &paths,
        &Palette::plain(),
        extract_migrate_args(&unknown_target),
        &fp,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("'nonexistent-remote' is not a configured Flatpak remote"),
        "{err}"
    );

    let valid = Cli::parse_from([
        "boreal",
        "--dry-run",
        "--no-color",
        "migrate",
        "org.example.Migratable",
        "--to",
        "fedora",
    ]);
    assert_eq!(
        cmd_migrate_with_backend(
            &valid,
            &paths,
            &Palette::plain(),
            extract_migrate_args(&valid),
            &fp
        )
        .await
        .unwrap(),
        BorealExitCode::Success
    );
}

fn extract_migrate_args(cli: &Cli) -> &MigrateArgs {
    match &cli.command {
        Command::Migrate(args) => args,
        _ => panic!("expected migrate command"),
    }
}

#[test]
fn undo_accepts_history_ids_and_reports_journal_entries_without_truncation() {
    let tmp = TestTempDir::new("undo-ids");
    let paths = BorealPaths::from_root(&tmp.path);
    let state = StateDb::open(&paths).unwrap();
    let tx_id = "gui-1797965680873-8";
    state
        .enqueue_tx(&TxRecord {
            tx_id: tx_id.to_string(),
            created_at: 1,
            updated_at: 1,
            priority: 0,
            state: TxState::Committed,
            phase_cancellable: false,
            backend: "dnf5".to_string(),
            operation: "install".to_string(),
            scope: InstallScope::System,
            lane: UpdateLane::Lane1Live,
            targets_json: "[\"goose\"]".to_string(),
            resolved_plan_json: None,
            pre_snapshot_ref: None,
            progress_pct: 100.0,
            bytes_done: 0,
            bytes_total: 0,
            retry_count: 0,
            error_code: None,
            error_detail: None,
            boot_id: "test-boot".to_string(),
        })
        .unwrap();

    let err = resolve_undo_history_id(tx_id, &paths)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("only supports numeric DNF5 history IDs"),
        "{err}"
    );
    assert!(err.contains(tx_id), "{err}");
    assert!(err.contains("dnf5"), "{err}");

    let err = resolve_undo_history_id("gui-unknown-id", &paths)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not found in the Boreal transaction journal"),
        "{err}"
    );

    assert_eq!(resolve_undo_history_id("58", &paths).unwrap(), 58);

    // History table must print the full ID so it can be pasted into `undo`.
    let rows = vec![UnifiedHistoryRow {
        source: "boreal:dnf5".to_string(),
        id: tx_id.to_string(),
        timestamp: 1,
        status: "committed".to_string(),
        description: "install [\"goose\"]".to_string(),
        items_count: 1,
    }];
    let table = history_table_rows(&rows, &Palette::plain());
    assert_eq!(table[0][0], tx_id);
}

#[tokio::test]
async fn install_rejects_unknown_app_ids_without_explicit_source() {
    let tmp = TestTempDir::new("install-unknown");
    let paths = BorealPaths::from_root(&tmp.path);
    let _db = seed_issue_catalog(&paths);

    for id in ["org.unknown.App", "unknown-tool-name"] {
        let cli = Cli::parse_from([
            "boreal",
            "--root",
            tmp.path.to_str().unwrap(),
            "--dry-run",
            "--no-color",
            "install",
            id,
        ]);
        let err = dispatch(&cli).await.unwrap_err().to_string();
        assert!(
            err.contains(&format!("no application found matching '{id}'")),
            "{id}: {err}"
        );
    }

    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "io.missioncenter.MissionCenter",
    ]);
    assert_eq!(dispatch(&cli).await.unwrap(), BorealExitCode::Success);

    // Explicit --source still allows choosing a backend without a catalog entry.
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "org.unknown.App",
        "--source",
        "flathub",
    ]);
    assert_eq!(dispatch(&cli).await.unwrap(), BorealExitCode::Success);

    // No synced catalog at all: unknown id without --source is rejected.
    let tmp2 = TestTempDir::new("install-unknown-nocat");
    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp2.path.to_str().unwrap(),
        "--dry-run",
        "--no-color",
        "install",
        "org.unknown.App",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(
        err.contains("no application found matching 'org.unknown.App'"),
        "{err}"
    );
}

#[tokio::test]
async fn storage_catalog_cache_excludes_downloads_and_media() {
    let tmp = TestTempDir::new("storage-cache");
    let paths = BorealPaths::from_root(&tmp.path);
    std::fs::create_dir_all(&paths.cache_dir).unwrap();
    std::fs::write(paths.cache_dir.join("catalog.g9.db"), vec![0u8; 4096]).unwrap();
    std::fs::write(paths.cache_dir.join("catalog.g9.db-wal"), vec![0u8; 512]).unwrap();
    std::fs::write(paths.cache_dir.join("catalog.g10.db"), vec![0u8; 8192]).unwrap();
    std::os::unix::fs::symlink("catalog.g10.db", paths.catalog_current()).unwrap();
    std::fs::create_dir_all(paths.cache_dir.join("downloads")).unwrap();
    std::fs::write(
        paths.cache_dir.join("downloads/chatgpt-x86_64.rpm"),
        vec![0u8; 65536],
    )
    .unwrap();
    std::fs::create_dir_all(paths.media_cache_dir()).unwrap();
    std::fs::write(paths.media_cache_dir().join("icon.webp"), vec![0u8; 1024]).unwrap();

    let audit = collect_storage_audit(&paths).await;
    assert_eq!(audit.boreal_catalog_cache_bytes, 4096 + 512 + 8192);
    assert_eq!(audit.boreal_media_cache_bytes, 1024);
    assert_eq!(audit.boreal_downloads_bytes, 65536);
}

#[tokio::test]
async fn sideload_rpm_warns_when_rpm_binary_missing_or_fails() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TestTempDir::new("sideload-rpm");
    let rpm_file = tmp.path.join("sample.rpm");
    std::fs::write(&rpm_file, b"\xED\xAB\xEE\xDBdummy-rpm").unwrap();

    // Missing rpm binary -> explicit warning, empty details not silent.
    let mut details = BTreeMap::new();
    let mut warnings = Vec::new();
    inspect_rpm_file(
        &rpm_file,
        std::path::Path::new("/nonexistent/boreal-test/missing-rpm"),
        &mut details,
        &mut warnings,
    )
    .await;
    assert!(details.is_empty());
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("rpm binary not found") && w.contains("skipped")),
        "{warnings:?}"
    );

    // Non-zero rpm exit -> warning instead of silence.
    let failing = tmp.path.join("fake-rpm-fail");
    std::fs::write(&failing, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut details = BTreeMap::new();
    let mut warnings = Vec::new();
    inspect_rpm_file(&rpm_file, &failing, &mut details, &mut warnings).await;
    assert!(details.is_empty());
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("rpm failed to inspect") && w.contains("skipped")),
        "{warnings:?}"
    );

    // Working rpm binary populates details (and scriptlet/unsigned warnings).
    let working = tmp.path.join("fake-rpm-ok");
    std::fs::write(
        &working,
        "#!/bin/sh\n\
         case \"$*\" in\n\
           *--scripts*) echo '/bin/sh scriptlet'; ;;\n\
           *) printf 'demo\\n1.0-1\\nx86_64\\nMIT\\nDemo package\\n(none)\\n';;\n\
         esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&working, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut details = BTreeMap::new();
    let mut warnings = Vec::new();
    inspect_rpm_file(&rpm_file, &working, &mut details, &mut warnings).await;
    assert_eq!(details.get("name").map(String::as_str), Some("demo"));
    assert_eq!(details.get("evr").map(String::as_str), Some("1.0-1"));
    assert_eq!(details.get("arch").map(String::as_str), Some("x86_64"));
    assert_eq!(details.get("license").map(String::as_str), Some("MIT"));
    assert_eq!(
        details.get("summary").map(String::as_str),
        Some("Demo package")
    );
    assert_eq!(details.get("signature").map(String::as_str), Some("(none)"));
    assert_eq!(
        details.get("root_scripts").map(String::as_str),
        Some("present")
    );
    assert!(
        warnings.iter().any(|w| w.contains("unsigned")),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("scriptlets")),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn sideload_rpm_integrate_is_rejected_with_clear_error() {
    let tmp = TestTempDir::new("sideload-integrate");
    let paths = BorealPaths::from_root(&tmp.path);
    let rpm_file = tmp.path.join("sample.rpm");
    std::fs::write(&rpm_file, b"\xED\xAB\xEE\xDBdummy-rpm").unwrap();

    let cli = Cli::parse_from([
        "boreal",
        "--root",
        tmp.path.to_str().unwrap(),
        "--no-color",
        "sideload",
        rpm_file.to_str().unwrap(),
        "--integrate",
    ]);
    let err = dispatch(&cli).await.unwrap_err().to_string();
    assert!(
        err.contains("--integrate is not supported for RPM"),
        "{err}"
    );
    assert!(err.contains("dnf5 install"), "{err}");

    // Confirm no accidental AppImage integration occurred.
    assert!(!paths.appimages_dir().exists());
}

#[tokio::test]
async fn legal_license_and_privacy_commands_run_offline_with_correct_exit_codes() {
    let tmp = TestTempDir::new("legal-cli");
    let root = tmp.path.to_str().unwrap();
    let ok_cases: Vec<Vec<&str>> = vec![
        vec!["boreal", "--root", root, "--no-color", "legal"],
        vec!["boreal", "--root", root, "--no-color", "legal", "privacy"],
        vec!["boreal", "--root", root, "--no-color", "legal", "terms"],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "legal",
            "disclaimer",
        ],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "legal",
            "trademarks",
        ],
        vec!["boreal", "--root", root, "--no-color", "legal", "license"],
        vec!["boreal", "--root", root, "--no-color", "legal", "security"],
        vec!["boreal", "--root", root, "--no-color", "legal", "--list"],
        vec!["boreal", "--root", root, "--json", "legal", "privacy"],
        vec!["boreal", "--root", root, "--no-color", "license"],
        vec!["boreal", "--root", root, "--json", "license"],
        vec!["boreal", "--root", root, "--no-color", "licenses"],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "licenses",
            "--search",
            "serde",
        ],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "licenses",
            "--license",
            "MPL-2.0",
        ],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "licenses",
            "--kind",
            "system",
        ],
        vec![
            "boreal",
            "--root",
            root,
            "--no-color",
            "licenses",
            "--show",
            "serde",
        ],
        vec![
            "boreal", "--root", root, "--json", "licenses", "--search", "nucleo",
        ],
        vec!["boreal", "--root", root, "--no-color", "privacy"],
        vec!["boreal", "--root", root, "--no-color", "privacy", "status"],
        vec!["boreal", "--root", root, "--json", "privacy", "status"],
    ];
    for argv in ok_cases {
        let cli = Cli::parse_from(&argv);
        assert_eq!(
            dispatch(&cli).await.unwrap(),
            BorealExitCode::Success,
            "case {argv:?}"
        );
    }

    // Unknown legal topic is a usage error (exit code 2), not a silent success.
    let bad_topic = Cli::parse_from(["boreal", "--root", root, "legal", "nonsense"]);
    assert_eq!(dispatch(&bad_topic).await.unwrap(), BorealExitCode::Usage);
    // Unknown dependency kind is a usage error.
    let bad_kind = Cli::parse_from(["boreal", "--root", root, "licenses", "--kind", "bogus"]);
    assert_eq!(dispatch(&bad_kind).await.unwrap(), BorealExitCode::Usage);
    // Unknown package for --show returns a runtime error.
    let bad_show = Cli::parse_from([
        "boreal",
        "--root",
        root,
        "licenses",
        "--show",
        "no-such-pkg-xyz",
    ]);
    assert_eq!(dispatch(&bad_show).await.unwrap(), BorealExitCode::Error);

    // Privacy status reports the isolated root and creates nothing on disk.
    let cli = Cli::parse_from(["boreal", "--root", root, "privacy", "status"]);
    assert_eq!(dispatch(&cli).await.unwrap(), BorealExitCode::Success);
    assert!(!tmp.path.join("cache").exists());
}

#[tokio::test]
async fn github_source_commands_add_list_toggle_remove_and_validate() {
    use boreal_core::github_sources::{GitHubRepoStore, curated_github_sources};
    let curated_len = curated_github_sources().len();
    let tmp = TestTempDir::new("github-cli");
    let root = tmp.path.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut argv = vec!["boreal", "--root", root, "--no-color"];
        argv.extend_from_slice(args);
        Cli::parse_from(argv)
    };
    // Empty list succeeds.
    assert_eq!(
        dispatch(&run(&["github", "list"])).await.unwrap(),
        BorealExitCode::Success
    );
    // Dry-run previews without creating the config file.
    assert_eq!(
        dispatch(&run(&["--dry-run", "github", "add", "Jrixalo/boreal"]))
            .await
            .unwrap(),
        BorealExitCode::Success
    );
    assert!(!GitHubRepoStore::store_path(&BorealPaths::from_root(&tmp.path)).exists());
    // Add by owner/repo, then add by URL dedupes case-insensitively.
    assert_eq!(
        dispatch(&run(&["github", "add", "Jrixalo/boreal"]))
            .await
            .unwrap(),
        BorealExitCode::Success
    );
    assert_eq!(
        dispatch(&run(&[
            "github",
            "add",
            "https://github.com/jrixalo/BOREAL"
        ]))
        .await
        .unwrap(),
        BorealExitCode::Usage
    );
    // Add by GitHub URL and verify persistence.
    assert_eq!(
        dispatch(&run(&[
            "github",
            "add",
            "https://www.github.com/owner/tool.git"
        ]))
        .await
        .unwrap(),
        BorealExitCode::Success
    );
    let paths = BorealPaths::from_root(&tmp.path);
    assert!(GitHubRepoStore::store_path(&paths).is_file());
    let store = GitHubRepoStore::load_for_paths(&paths);
    assert_eq!(store.len(), curated_len + 2);
    assert!(store.find("Jrixalo/boreal").is_some());
    assert!(store.find("https://github.com/owner/tool").is_some());
    // List / toggle / structured output succeed.
    for args in [
        vec!["github", "list", "--json"],
        vec!["github", "disable", "Jrixalo/boreal"],
        vec!["github", "list"],
        vec!["github", "enable", "Jrixalo/boreal"],
    ] {
        assert_eq!(
            dispatch(&run(&args)).await.unwrap(),
            BorealExitCode::Success,
            "{args:?}"
        );
    }
    assert!(
        GitHubRepoStore::load_for_paths(&paths)
            .find("Jrixalo/boreal")
            .unwrap()
            .enabled
    );
    // Invalid input is usage error 2; removing unknown repo is runtime error 1.
    assert_eq!(
        dispatch(&run(&["github", "add", "not a repo"]))
            .await
            .unwrap(),
        BorealExitCode::Usage
    );
    assert_eq!(
        dispatch(&run(&["github", "add", "https://gitlab.com/a/b"]))
            .await
            .unwrap(),
        BorealExitCode::Usage
    );
    assert_eq!(
        dispatch(&run(&["github", "remove", "owner/missing"]))
            .await
            .unwrap(),
        BorealExitCode::Error
    );
    // Remove by URL works and leaves curated defaults plus the other added source.
    assert_eq!(
        dispatch(&run(&["github", "remove", "https://github.com/owner/tool"]))
            .await
            .unwrap(),
        BorealExitCode::Success
    );
    let store = GitHubRepoStore::load_for_paths(&paths);
    assert_eq!(store.len(), curated_len + 1);
    assert!(store.find("owner/tool").is_none());
    assert!(store.find("Jrixalo/boreal").is_some());
}

#[test]
fn bundled_legal_text_strips_spdx_headers_for_readers() {
    let privacy = boreal_core::legal::DOC_PRIVACY;
    let text = boreal_core::legal::document_text(&privacy);
    assert!(text.starts_with("# Boreal Privacy Policy"));
    assert!(!text.contains("SPDX-License-Identifier"));
    let trademarks = boreal_core::legal::document_text(&boreal_core::legal::DOC_TRADEMARKS);
    assert!(trademarks.contains("Copyright"));
    assert!(trademarks.contains("Boreal™"));
    let license = boreal_core::legal::document_text(&boreal_core::legal::DOC_LICENSE);
    assert!(license.starts_with("                    GNU GENERAL PUBLIC LICENSE"));
}
