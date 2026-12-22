// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Milestone 3 Chaos, Security, I18n/RTL & Search MRR@5 / Latency Regression Suite.
//!
//! Run with `--release -- --nocapture` to print exact 10k-catalog MRR@5 and p50/p99 ms metrics:
//! `cargo test --release -p boreal-core --test chaos_and_perf -- --nocapture`

use boreal_core::blueprint::{
    BlueprintError, BlueprintOrigin, MAX_BLUEPRINT_YAML_BYTES, from_yaml, validate_blueprint,
};
use boreal_core::i18n::{
    FluentBundle, FluentValue, LRI, PDI, PluralCategory, format_bytes_localized, is_rtl_locale,
    isolate_first_strong, isolate_ltr, plural_category,
};
use boreal_core::vercmp::vercmp;
use boreal_core::{
    AdvisoryPackage, AdvisoryRecord, AppKind, AppRecord, BinaryRecord, Blueprint, BlueprintApp,
    BlueprintAppImage, BlueprintCliTool, BlueprintPermissions, BlueprintProfile, BorealPaths,
    CatalogBuilder, CatalogDb, CliOverlayEntry, ConfinementTier, InstallScope, PackageRecord,
    PermissionEntry, SearchEngine, SearchFilters, SourceKind, StateDb, TrustTier, TxRecord,
    TxState, TxStepRecord, UpdateLane, classify_confinement, normalize_search_key, source_bits,
};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::time::Instant;
use tempfile::TempDir;

const CLI_OVERLAY_JSON: &str = include_str!("../../../data/cli-overlay.json");

// ============================================================================
// Helpers for 10,000-Entry Synthetic Fedora Catalog
// ============================================================================

struct GuiAppSeed {
    canonical_id: &'static str,
    display_name: &'static str,
    summary: &'static str,
    categories: &'static [&'static str],
    keywords: &'static [&'static str],
    bin_name: Option<&'static str>,
    rpm_name: Option<&'static str>,
    popularity: f64,
    verified: bool,
    installed: bool,
    is_foss: bool,
}

const GUI_APP_SEEDS: &[GuiAppSeed] = &[
    GuiAppSeed {
        canonical_id: "org.mozilla.firefox",
        display_name: "Firefox",
        summary: "Fast, private and safe web browser by Mozilla",
        categories: &["Network", "WebBrowser"],
        keywords: &["browser", "web", "internet", "mozilla"],
        bin_name: Some("firefox"),
        rpm_name: Some("firefox"),
        popularity: 100.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.blender.Blender",
        display_name: "Blender",
        summary: "Free and open source 3D creation suite for modeling, animation, and rendering",
        categories: &["Graphics", "3DGraphics"],
        keywords: &["3d", "modeling", "animation", "render"],
        bin_name: Some("blender"),
        rpm_name: Some("blender"),
        popularity: 96.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.gimp.GIMP",
        display_name: "GIMP",
        summary: "GNU Image Manipulation Program for photo retouching and image editing",
        categories: &["Graphics", "2DGraphics"],
        keywords: &["photo", "image", "editor", "raster"],
        bin_name: Some("gimp"),
        rpm_name: Some("gimp"),
        popularity: 94.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.obsproject.Studio",
        display_name: "OBS Studio",
        summary: "Live streaming and screen recorder software for video production",
        categories: &["AudioVideo", "Recorder"],
        keywords: &["screen", "recorder", "streaming", "broadcast", "obs"],
        bin_name: Some("obs"),
        rpm_name: Some("obs-studio"),
        popularity: 95.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.inkscape.Inkscape",
        display_name: "Inkscape",
        summary: "Professional vector graphics editor for SVG illustration and design",
        categories: &["Graphics", "VectorGraphics"],
        keywords: &["vector", "svg", "graphics", "illustration"],
        bin_name: Some("inkscape"),
        rpm_name: Some("inkscape"),
        popularity: 92.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.kde.krita",
        display_name: "Krita",
        summary: "Digital painting and illustration studio for concept artists",
        categories: &["Graphics", "2DGraphics"],
        keywords: &["painting", "drawing", "art", "brushes"],
        bin_name: Some("krita"),
        rpm_name: Some("krita"),
        popularity: 91.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "md.obsidian.Obsidian",
        display_name: "Obsidian",
        summary: "Private and flexible markdown knowledge base and note taking workspace",
        categories: &["Office", "Utility"],
        keywords: &["markdown", "notes", "knowledge", "wiki"],
        bin_name: None,
        rpm_name: None,
        popularity: 93.0,
        verified: true,
        installed: false,
        is_foss: false,
    },
    GuiAppSeed {
        canonical_id: "org.videolan.VLC",
        display_name: "VLC",
        summary: "Versatile cross-platform media player for video and audio playback",
        categories: &["AudioVideo", "Player"],
        keywords: &["video", "media", "player", "movie"],
        bin_name: Some("vlc"),
        rpm_name: Some("vlc"),
        popularity: 95.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.audacityteam.Audacity",
        display_name: "Audacity",
        summary: "Multi-track audio editor and sound recorder",
        categories: &["AudioVideo", "Audio"],
        keywords: &["audio", "sound", "podcast", "waveform"],
        bin_name: Some("audacity"),
        rpm_name: Some("audacity"),
        popularity: 89.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.mozilla.Thunderbird",
        display_name: "Thunderbird",
        summary: "Open source email client, calendar, and RSS newsreader",
        categories: &["Network", "Email"],
        keywords: &["email", "mail", "calendar", "imap"],
        bin_name: Some("thunderbird"),
        rpm_name: Some("thunderbird"),
        popularity: 90.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.bitwarden.desktop",
        display_name: "Bitwarden",
        summary: "Secure open source password manager and encrypted vault",
        categories: &["Utility", "Security"],
        keywords: &["password", "manager", "vault", "security", "2fa"],
        bin_name: None,
        rpm_name: None,
        popularity: 92.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.keepassxc.KeePassXC",
        display_name: "KeePassXC",
        summary: "Offline cross-platform password vault using KDBX encryption",
        categories: &["Utility", "Security"],
        keywords: &["password", "kdbx", "offline", "credentials"],
        bin_name: Some("keepassxc"),
        rpm_name: Some("keepassxc"),
        popularity: 88.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.kde.kdenlive",
        display_name: "Kdenlive",
        summary: "Non-linear video editor for professional timeline editing",
        categories: &["AudioVideo", "Video"],
        keywords: &["video", "editor", "nonlinear", "montage"],
        bin_name: Some("kdenlive"),
        rpm_name: Some("kdenlive"),
        popularity: 90.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.darktable.Darktable",
        display_name: "Darktable",
        summary: "Open source photography workflow application and RAW developer",
        categories: &["Graphics", "Photography"],
        keywords: &["raw", "photography", "lightroom", "color"],
        bin_name: Some("darktable"),
        rpm_name: Some("darktable"),
        popularity: 85.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.github.tchx84.Flatseal",
        display_name: "Flatseal",
        summary: "Manage Flatpak sandbox permissions and overrides graphically",
        categories: &["System", "Settings"],
        keywords: &["flatpak", "permissions", "sandbox", "overrides"],
        bin_name: None,
        rpm_name: None,
        popularity: 89.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.wireshark.Wireshark",
        display_name: "Wireshark",
        summary: "Network protocol analyzer and packet inspection tool",
        categories: &["Network", "Monitor"],
        keywords: &["packets", "network", "pcap", "sniffer"],
        bin_name: Some("wireshark"),
        rpm_name: Some("wireshark"),
        popularity: 88.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.qbittorrent.qBittorrent",
        display_name: "qBittorrent",
        summary: "Fast open source BitTorrent download client",
        categories: &["Network", "FileTransfer"],
        keywords: &["torrent", "bittorrent", "p2p"],
        bin_name: Some("qbittorrent"),
        rpm_name: Some("qbittorrent"),
        popularity: 87.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.filezillaproject.Filezilla",
        display_name: "FileZilla",
        summary: "Cross-platform FTP, FTPS, and SFTP file transfer client",
        categories: &["Network", "FileTransfer"],
        keywords: &["ftp", "sftp", "upload", "server"],
        bin_name: Some("filezilla"),
        rpm_name: Some("filezilla"),
        popularity: 84.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.godotengine.Godot",
        display_name: "Godot Engine",
        summary: "Feature-packed cross-platform 2D and 3D open source game engine",
        categories: &["Development", "IDE"],
        keywords: &["game", "engine", "gdscript", "3d"],
        bin_name: Some("godot"),
        rpm_name: Some("godot"),
        popularity: 91.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.kicad.KiCad",
        display_name: "KiCad",
        summary: "Electronic schematic capture and PCB layout EDA suite",
        categories: &["Development", "Electronics"],
        keywords: &["pcb", "eda", "circuit", "electronics"],
        bin_name: Some("kicad"),
        rpm_name: Some("kicad"),
        popularity: 85.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.freecad.FreeCAD",
        display_name: "FreeCAD",
        summary: "Parametric 3D CAD modeler for engineering and product design",
        categories: &["Graphics", "Engineering"],
        keywords: &["cad", "parametric", "3d", "mechanical"],
        bin_name: Some("freecad"),
        rpm_name: Some("freecad"),
        popularity: 86.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.calibre_ebook.calibre",
        display_name: "Calibre",
        summary: "Comprehensive e-book library manager and format converter",
        categories: &["Office", "Utility"],
        keywords: &["ebook", "epub", "kindle", "library"],
        bin_name: Some("calibre"),
        rpm_name: Some("calibre"),
        popularity: 84.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.zotero.Zotero",
        display_name: "Zotero",
        summary: "Research assistant to collect, organize, and cite scholarly sources",
        categories: &["Office", "Science"],
        keywords: &["citations", "bibliography", "academic", "papers"],
        bin_name: None,
        rpm_name: None,
        popularity: 83.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "org.signal.Signal",
        display_name: "Signal",
        summary: "End-to-end encrypted private messenger for voice, video, and chat",
        categories: &["Network", "InstantMessaging"],
        keywords: &["chat", "messenger", "encrypted", "privacy"],
        bin_name: None,
        rpm_name: None,
        popularity: 91.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.discordapp.Discord",
        display_name: "Discord",
        summary: "Voice, video, and text communication platform for communities",
        categories: &["Network", "InstantMessaging"],
        keywords: &["chat", "voice", "gaming", "community"],
        bin_name: None,
        rpm_name: None,
        popularity: 92.0,
        verified: true,
        installed: false,
        is_foss: false,
    },
    GuiAppSeed {
        canonical_id: "org.libreoffice.LibreOffice",
        display_name: "LibreOffice",
        summary: "Full-featured open source office productivity suite",
        categories: &["Office"],
        keywords: &["documents", "spreadsheet", "writer", "calc"],
        bin_name: Some("libreoffice"),
        rpm_name: Some("libreoffice"),
        popularity: 93.0,
        verified: true,
        installed: true,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.valvesoftware.Steam",
        display_name: "Steam",
        summary: "Digital gaming storefront and Proton Linux game launcher",
        categories: &["Game"],
        keywords: &["games", "proton", "gaming", "store"],
        bin_name: Some("steam"),
        rpm_name: Some("steam"),
        popularity: 94.0,
        verified: true,
        installed: false,
        is_foss: false,
    },
    GuiAppSeed {
        canonical_id: "io.github.flattool.Warehouse",
        display_name: "Warehouse",
        summary: "Manage Flatpak apps, user data snapshots, and remotes",
        categories: &["System", "Utility"],
        keywords: &["flatpak", "snapshots", "cleanup", "remotes"],
        bin_name: None,
        rpm_name: None,
        popularity: 85.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "io.missioncenter.MissionCenter",
        display_name: "Mission Center",
        summary: "Modern system monitor for CPU, memory, disk, network, and GPU",
        categories: &["System", "Monitor"],
        keywords: &["monitor", "gpu", "cpu", "processes", "task"],
        bin_name: None,
        rpm_name: None,
        popularity: 86.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "dev.zed.Zed",
        display_name: "Zed",
        summary: "High-performance GPU-accelerated collaborative code editor",
        categories: &["Development", "TextEditor"],
        keywords: &["code", "editor", "rust", "ide"],
        bin_name: Some("zed"),
        rpm_name: None,
        popularity: 88.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
    GuiAppSeed {
        canonical_id: "com.visualstudio.code",
        display_name: "Visual Studio Code",
        summary: "Extensible code editor with integrated debugging and Git control",
        categories: &["Development", "IDE"],
        keywords: &["vscode", "code", "editor", "ide"],
        bin_name: Some("code"),
        rpm_name: Some("code"),
        popularity: 94.0,
        verified: true,
        installed: false,
        is_foss: false,
    },
    GuiAppSeed {
        canonical_id: "org.alacritty.Alacritty",
        display_name: "Alacritty",
        summary: "Fast cross-platform OpenGL terminal emulator",
        categories: &["System", "TerminalEmulator"],
        keywords: &["terminal", "gpu", "shell", "rust"],
        bin_name: Some("alacritty"),
        rpm_name: Some("alacritty"),
        popularity: 84.0,
        verified: true,
        installed: false,
        is_foss: true,
    },
];

fn make_pkg(
    app_id: i64,
    source_kind: SourceKind,
    origin: &str,
    pkg_name: &str,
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
        scope: InstallScope::System,
        branch: if source_kind == SourceKind::Flatpak {
            "stable".to_string()
        } else {
            String::new()
        },
        ref_string: if source_kind == SourceKind::Flatpak {
            format!("app/{pkg_name}/x86_64/stable")
        } else {
            format!("{pkg_name}-1.0.0-1.fc45.x86_64")
        },
        is_installed,
        installed_evr: if is_installed {
            Some("1.0.0-1.fc45".to_string())
        } else {
            None
        },
        available_evr: Some("1.0.0-1.fc45".to_string()),
        has_update: false,
        install_reason: if is_installed {
            "user".to_string()
        } else {
            "available".to_string()
        },
        download_bytes: 1_500_000,
        install_bytes: 4_500_000,
        license_spdx: Some("MIT".to_string()),
        summary: String::new(),
        homepage_url: None,
        source_rpm: None,
        comps_group: None,
        flatpak_runtime: if source_kind == SourceKind::Flatpak {
            Some("org.freedesktop.Platform/x86_64/24.08".to_string())
        } else {
            None
        },
        flatpak_eol: None,
        build_time: 1_760_000_000,
        install_time: 0,
        provenance_json: None,
    }
}

fn build_10k_fedora_catalog(paths: &BorealPaths) -> CatalogDb {
    let mut builder = CatalogBuilder::begin(paths).expect("begin 10k catalog");
    builder
        .connection_mut()
        .execute_batch("BEGIN TRANSACTION;")
        .expect("begin tx");

    let mut total_apps = 0usize;
    let mut seen_rpms = std::collections::HashSet::new();

    // 1. Seed iconic multi-source GUI apps
    for seed in GUI_APP_SEEDS {
        let mut source_mask = source_bits::FLATPAK_FLATHUB;
        if seed.rpm_name.is_some() {
            source_mask |= source_bits::RPM_FEDORA | source_bits::FLATPAK_FEDORA_OCI;
        }
        let app_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: seed.canonical_id.to_string(),
                app_kind: AppKind::Desktop,
                display_name: seed.display_name.to_string(),
                name_norm: normalize_search_key(seed.display_name),
                name_en: seed.display_name.to_string(),
                summary: seed.summary.to_string(),
                summary_en: seed.summary.to_string(),
                description_md: Some(seed.summary.to_string()),
                developer_name: Some("Upstream Project".to_string()),
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some(if seed.is_foss {
                    "GPL-3.0-or-later".to_string()
                } else {
                    "LicenseRef-proprietary".to_string()
                }),
                is_foss: seed.is_foss,
                trust_tier: if seed.is_foss && seed.verified {
                    TrustTier::Tier1OfficialOrVerifiedFoss
                } else {
                    TrustTier::Tier2VerifiedUpstreamBinary
                },
                is_verified: seed.verified,
                verify_method: Some("website".to_string()),
                verify_detail: Some("upstream".to_string()),
                source_mask,
                installed_mask: if seed.installed {
                    source_bits::FLATPAK_FLATHUB
                } else {
                    0
                },
                has_update: false,
                has_security_update: seed.canonical_id == "org.mozilla.firefox",
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: seed.categories.iter().map(|s| (*s).to_string()).collect(),
                keywords: seed.keywords.iter().map(|s| (*s).to_string()).collect(),
                oars_rating_json: None,
                popularity_score: seed.popularity,
                desktop_id: Some(format!("{}.desktop", seed.canonical_id)),
                aliases: vec![],
                updated_at: 1_760_000_000,
            })
            .expect("insert gui app");
        total_apps += 1;

        let fp_pkg = builder
            .insert_package(&make_pkg(
                app_id,
                SourceKind::Flatpak,
                "flathub",
                seed.canonical_id,
                seed.installed,
            ))
            .expect("insert flathub pkg");

        builder
            .insert_permission(
                app_id,
                Some(fp_pkg),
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

        if let Some(rpm_name) = seed.rpm_name
            && seen_rpms.insert(rpm_name.to_string())
        {
            let rpm_pkg = builder
                .insert_package(&make_pkg(
                    app_id,
                    SourceKind::Rpm,
                    "fedora",
                    rpm_name,
                    false,
                ))
                .expect("insert rpm pkg");
            if let Some(bin) = seed.bin_name {
                builder
                    .insert_binary(&BinaryRecord {
                        bin_name: bin.to_string(),
                        full_path: format!("/usr/bin/{bin}"),
                        package_id: rpm_pkg,
                        app_id,
                        is_primary: true,
                    })
                    .expect("insert gui bin");
            }
        }

        if seed.canonical_id == "org.mozilla.firefox" {
            builder
                .insert_advisory(&AdvisoryRecord {
                    advisory_id: "FEDORA-2026-4242".to_string(),
                    advisory_type: "security".to_string(),
                    severity: "critical".to_string(),
                    title: "Firefox critical security advisory".to_string(),
                    description: "Fixes memory corruption CVE".to_string(),
                    issued_at: 1_760_000_000,
                    cve_ids: vec!["CVE-2026-4242".to_string()],
                    bz_ids: vec!["2399999".to_string()],
                    bodhi_url: None,
                    packages: vec![AdvisoryPackage {
                        pkg_name: "org.mozilla.firefox".to_string(),
                        arch: "x86_64".to_string(),
                        fixed_evr: "138.0".to_string(),
                        affects_installed: true,
                    }],
                })
                .expect("insert firefox cve");
        }
    }

    // 2. Seed all curated CLI tools from `data/cli-overlay.json`
    let cli_entries: Vec<CliOverlayEntry> =
        serde_json::from_str(CLI_OVERLAY_JSON).expect("parse data/cli-overlay.json");
    assert!(
        cli_entries.len() >= 164,
        "expected at least 164 curated CLI tools, got {}",
        cli_entries.len()
    );
    let mut seen_brew = std::collections::HashSet::new();

    for entry in &cli_entries {
        let mut source_mask = source_bits::RPM_FEDORA;
        if entry.homebrew.is_some() {
            source_mask |= source_bits::HOMEBREW;
        }
        let pop = match entry.pop_tier {
            1 => 92.0,
            2 => 78.0,
            _ => 64.0,
        };
        let canonical_id = format!("cli:{}", entry.rpm);
        let app_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id,
                app_kind: AppKind::CliCurated,
                display_name: entry.name.clone(),
                name_norm: normalize_search_key(&entry.name),
                name_en: entry.name.clone(),
                summary: entry.summary.clone(),
                summary_en: entry.summary.clone(),
                description_md: Some(entry.summary.clone()),
                developer_name: None,
                homepage_url: entry.homepage.clone(),
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("MIT".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: Some("fedora-official".to_string()),
                verify_detail: Some("Fedora Koji".to_string()),
                source_mask,
                installed_mask: if matches!(entry.rpm.as_str(), "ripgrep" | "fd-find" | "jq") {
                    source_bits::RPM_FEDORA
                } else {
                    0
                },
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: entry.categories.clone(),
                keywords: entry.tags.clone(),
                oars_rating_json: None,
                popularity_score: pop,
                desktop_id: None,
                aliases: vec![entry.rpm.clone()],
                updated_at: 1_760_000_000,
            })
            .expect("insert curated cli");
        total_apps += 1;

        if seen_rpms.insert(entry.rpm.clone()) {
            let rpm_pkg = builder
                .insert_package(&make_pkg(
                    app_id,
                    SourceKind::Rpm,
                    "fedora",
                    &entry.rpm,
                    matches!(entry.rpm.as_str(), "ripgrep" | "fd-find" | "jq"),
                ))
                .expect("insert cli rpm pkg");

            for (bi, bin) in entry.binaries.iter().enumerate() {
                builder
                    .insert_binary(&BinaryRecord {
                        bin_name: bin.clone(),
                        full_path: format!("/usr/bin/{bin}"),
                        package_id: rpm_pkg,
                        app_id,
                        is_primary: bi == 0,
                    })
                    .expect("insert cli binary");
            }
        }

        if let Some(brew_formula) = &entry.homebrew
            && seen_brew.insert(brew_formula.clone())
        {
            builder
                .insert_package(&make_pkg(
                    app_id,
                    SourceKind::Homebrew,
                    "homebrew",
                    brew_formula,
                    false,
                ))
                .expect("insert cli brew pkg");
        }
    }

    // 3. Adversarial `-devel` / `-debuginfo` / `-libs` distractors competing with top targets
    let distractor_bases = [
        "firefox",
        "blender",
        "gimp",
        "inkscape",
        "krita",
        "vlc",
        "audacity",
        "ffmpeg",
        "neovim",
        "ripgrep",
        "wireshark",
        "kdenlive",
        "darktable",
        "thunderbird",
        "obs-studio",
        "godot",
        "freecad",
        "kicad",
        "openssl",
        "gtk4",
        "qt6-qtbase",
        "mesa",
        "pipewire",
        "systemd",
    ];
    for base in distractor_bases {
        for suffix in ["-devel", "-debuginfo", "-libs", "-doc", "-static"] {
            let pkg_name = format!("{base}{suffix}");
            let app_id = builder
                .insert_app(&AppRecord {
                    app_id: 0,
                    canonical_id: format!("rpm:{pkg_name}"),
                    app_kind: AppKind::Library,
                    display_name: pkg_name.clone(),
                    name_norm: normalize_search_key(&pkg_name),
                    name_en: pkg_name.clone(),
                    summary: format!(
                        "Development headers, debug symbols or shared libs for {base}"
                    ),
                    summary_en: format!("Libraries and headers for {base}"),
                    description_md: None,
                    developer_name: None,
                    homepage_url: None,
                    vcs_url: None,
                    bugtracker_url: None,
                    license_spdx: Some("LGPL-2.1-or-later".to_string()),
                    is_foss: true,
                    trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                    is_verified: true,
                    verify_method: None,
                    verify_detail: None,
                    source_mask: source_bits::RPM_FEDORA,
                    installed_mask: 0,
                    has_update: false,
                    has_security_update: false,
                    icon_local_path: None,
                    icon_remote_url: None,
                    accent_color_hex: None,
                    screenshots: vec![],
                    categories: vec!["System".to_string()],
                    keywords: vec![],
                    oars_rating_json: None,
                    popularity_score: 2.0,
                    desktop_id: None,
                    aliases: vec![],
                    updated_at: 1_760_000_000,
                })
                .expect("insert distractor");
            builder
                .insert_package(&make_pkg(
                    app_id,
                    SourceKind::Rpm,
                    "fedora",
                    &pkg_name,
                    false,
                ))
                .expect("insert distractor pkg");
            total_apps += 1;
        }
    }

    // 4. Flatpak runtimes (excluded by default like libraries)
    for rt in [
        "org.freedesktop.Platform",
        "org.freedesktop.Sdk",
        "org.gnome.Platform",
        "org.kde.Platform",
        "org.fedoraproject.Platform",
    ] {
        let app_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: rt.to_string(),
                app_kind: AppKind::Runtime,
                display_name: rt.to_string(),
                name_norm: normalize_search_key(rt),
                name_en: rt.to_string(),
                summary: "Shared Flatpak runtime environment".to_string(),
                summary_en: "Shared Flatpak runtime environment".to_string(),
                description_md: None,
                developer_name: None,
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("GPL-2.0-or-later".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: None,
                verify_detail: None,
                source_mask: source_bits::FLATPAK_FLATHUB,
                installed_mask: 0,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: vec!["System".to_string()],
                keywords: vec![],
                oars_rating_json: None,
                popularity_score: 1.0,
                desktop_id: None,
                aliases: vec![],
                updated_at: 1_760_000_000,
            })
            .expect("insert runtime");
        builder
            .insert_package(&make_pkg(app_id, SourceKind::Flatpak, "flathub", rt, false))
            .expect("insert runtime pkg");
        total_apps += 1;
    }

    // 5. Fill remaining raw Fedora RPMs to reach >= 10,000 total catalog entries!
    let target_total = 10_000usize;
    let remaining = target_total.saturating_sub(total_apps);
    let rpm_prefixes = [
        "python3-mod",
        "perl-ext",
        "rust-crate",
        "golang-pkg",
        "texlive-pkg",
        "libcore",
        "fedora-util",
        "xorg-drv",
        "kernel-mod",
        "sys-daemon",
    ];
    let rpm_suffixes = ["", "-devel", "-debuginfo", "-libs", "-doc"];

    for i in 0..remaining {
        let prefix = rpm_prefixes[i % rpm_prefixes.len()];
        let suffix = rpm_suffixes[i % rpm_suffixes.len()];
        let pkg_name = format!("{prefix}-{i:05}{suffix}");
        let is_lib = !suffix.is_empty() || prefix.starts_with("lib");
        let kind = if is_lib {
            AppKind::Library
        } else {
            AppKind::CliTool
        };
        let app_id = builder
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: format!("rpm:{pkg_name}"),
                app_kind: kind,
                display_name: pkg_name.clone(),
                name_norm: normalize_search_key(&pkg_name),
                name_en: pkg_name.clone(),
                summary: format!("Fedora repository package {pkg_name} component"),
                summary_en: format!("Fedora repository package {pkg_name} component"),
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
                source_mask: source_bits::RPM_FEDORA,
                installed_mask: 0,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: vec!["Utility".to_string()],
                keywords: vec![],
                oars_rating_json: None,
                popularity_score: (i % 15) as f64,
                desktop_id: None,
                aliases: vec![],
                updated_at: 1_760_000_000,
            })
            .expect("insert filler rpm");

        let pkg_id = builder
            .insert_package(&make_pkg(
                app_id,
                SourceKind::Rpm,
                "fedora",
                &pkg_name,
                false,
            ))
            .expect("insert filler pkg");

        if !is_lib && i % 4 == 0 {
            let bin_name = format!("futil-{i:05}");
            builder
                .insert_binary(&BinaryRecord {
                    bin_name: bin_name.clone(),
                    full_path: format!("/usr/bin/{bin_name}"),
                    package_id: pkg_id,
                    app_id,
                    is_primary: true,
                })
                .expect("insert filler bin");
        }
    }

    builder
        .connection_mut()
        .execute_batch("COMMIT;")
        .expect("commit tx");
    builder.finish().expect("finish 10k catalog");

    let db = CatalogDb::open_current(paths).expect("open 10k catalog");
    let stats = db.catalog_stats().expect("stats");
    assert!(
        stats.apps_count >= 10_000,
        "expected >= 10,000 catalog apps, got {}",
        stats.apps_count
    );
    db
}

// ============================================================================
// 1. Golden 10k-Catalog Search Benchmark: MRR@5 >= 0.94 & p50/p99 Latency Gate
// ============================================================================

#[test]
fn golden_search_benchmark_10k_mrr5_and_latency_gate() {
    let tmp = TempDir::new().expect("tempdir");
    let paths = BorealPaths::from_root(tmp.path());
    let db = build_10k_fedora_catalog(&paths);
    let stats = db.catalog_stats().expect("catalog stats");
    let engine = SearchEngine::new();

    struct GoldenQuery {
        query: &'static str,
        expected_canonical_id: &'static str,
        cli_only: bool,
    }

    // 60 diverse golden queries across 1–2 char bins, exact GUI/CLI names, prefixes,
    // infixes, typos, natural-language intents, operators, and `cli_only` filter.
    let golden: &[GoldenQuery] = &[
        // 1–2 char CLI binaries (8)
        GoldenQuery {
            query: "rg",
            expected_canonical_id: "cli:ripgrep",
            cli_only: false,
        },
        GoldenQuery {
            query: "fd",
            expected_canonical_id: "cli:fd-find",
            cli_only: false,
        },
        GoldenQuery {
            query: "jq",
            expected_canonical_id: "cli:jq",
            cli_only: false,
        },
        GoldenQuery {
            query: "yq",
            expected_canonical_id: "cli:yq",
            cli_only: false,
        },
        GoldenQuery {
            query: "hx",
            expected_canonical_id: "cli:helix",
            cli_only: false,
        },
        GoldenQuery {
            query: "gh",
            expected_canonical_id: "cli:gh",
            cli_only: false,
        },
        GoldenQuery {
            query: "uv",
            expected_canonical_id: "cli:uv",
            cli_only: false,
        },
        GoldenQuery {
            query: "ya",
            expected_canonical_id: "cli:yazi",
            cli_only: false,
        },
        // Exact GUI app names (14)
        GoldenQuery {
            query: "firefox",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "blender",
            expected_canonical_id: "org.blender.Blender",
            cli_only: false,
        },
        GoldenQuery {
            query: "gimp",
            expected_canonical_id: "org.gimp.GIMP",
            cli_only: false,
        },
        GoldenQuery {
            query: "obs studio",
            expected_canonical_id: "com.obsproject.Studio",
            cli_only: false,
        },
        GoldenQuery {
            query: "inkscape",
            expected_canonical_id: "org.inkscape.Inkscape",
            cli_only: false,
        },
        GoldenQuery {
            query: "krita",
            expected_canonical_id: "org.kde.krita",
            cli_only: false,
        },
        GoldenQuery {
            query: "obsidian",
            expected_canonical_id: "md.obsidian.Obsidian",
            cli_only: false,
        },
        GoldenQuery {
            query: "vlc",
            expected_canonical_id: "org.videolan.VLC",
            cli_only: false,
        },
        GoldenQuery {
            query: "audacity",
            expected_canonical_id: "org.audacityteam.Audacity",
            cli_only: false,
        },
        GoldenQuery {
            query: "thunderbird",
            expected_canonical_id: "org.mozilla.Thunderbird",
            cli_only: false,
        },
        GoldenQuery {
            query: "bitwarden",
            expected_canonical_id: "com.bitwarden.desktop",
            cli_only: false,
        },
        GoldenQuery {
            query: "kdenlive",
            expected_canonical_id: "org.kde.kdenlive",
            cli_only: false,
        },
        GoldenQuery {
            query: "flatseal",
            expected_canonical_id: "com.github.tchx84.Flatseal",
            cli_only: false,
        },
        GoldenQuery {
            query: "wireshark",
            expected_canonical_id: "org.wireshark.Wireshark",
            cli_only: false,
        },
        // Exact CLI names & natural-language intents (10)
        GoldenQuery {
            query: "ripgrep",
            expected_canonical_id: "cli:ripgrep",
            cli_only: false,
        },
        GoldenQuery {
            query: "neovim",
            expected_canonical_id: "cli:neovim",
            cli_only: false,
        },
        GoldenQuery {
            query: "ffmpeg",
            expected_canonical_id: "cli:ffmpeg-free",
            cli_only: false,
        },
        GoldenQuery {
            query: "btop",
            expected_canonical_id: "cli:btop",
            cli_only: false,
        },
        GoldenQuery {
            query: "zellij",
            expected_canonical_id: "cli:zellij",
            cli_only: false,
        },
        GoldenQuery {
            query: "podman",
            expected_canonical_id: "cli:podman",
            cli_only: false,
        },
        GoldenQuery {
            query: "web browser",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "screen recorder",
            expected_canonical_id: "com.obsproject.Studio",
            cli_only: false,
        },
        GoldenQuery {
            query: "password manager",
            expected_canonical_id: "com.bitwarden.desktop",
            cli_only: false,
        },
        GoldenQuery {
            query: "vector graphics",
            expected_canonical_id: "org.inkscape.Inkscape",
            cli_only: false,
        },
        // Prefix queries (8)
        GoldenQuery {
            query: "firef",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "blend",
            expected_canonical_id: "org.blender.Blender",
            cli_only: false,
        },
        GoldenQuery {
            query: "inksc",
            expected_canonical_id: "org.inkscape.Inkscape",
            cli_only: false,
        },
        GoldenQuery {
            query: "obsid",
            expected_canonical_id: "md.obsidian.Obsidian",
            cli_only: false,
        },
        GoldenQuery {
            query: "thund",
            expected_canonical_id: "org.mozilla.Thunderbird",
            cli_only: false,
        },
        GoldenQuery {
            query: "bitwa",
            expected_canonical_id: "com.bitwarden.desktop",
            cli_only: false,
        },
        GoldenQuery {
            query: "ripg",
            expected_canonical_id: "cli:ripgrep",
            cli_only: false,
        },
        GoldenQuery {
            query: "wiresh",
            expected_canonical_id: "org.wireshark.Wireshark",
            cli_only: false,
        },
        // Infix substring queries (6)
        GoldenQuery {
            query: "ffmp",
            expected_canonical_id: "cli:ffmpeg-free",
            cli_only: false,
        },
        GoldenQuery {
            query: "lende",
            expected_canonical_id: "org.blender.Blender",
            cli_only: false,
        },
        GoldenQuery {
            query: "sidian",
            expected_canonical_id: "md.obsidian.Obsidian",
            cli_only: false,
        },
        GoldenQuery {
            query: "tseal",
            expected_canonical_id: "com.github.tchx84.Flatseal",
            cli_only: false,
        },
        GoldenQuery {
            query: "rrent",
            expected_canonical_id: "org.qbittorrent.qBittorrent",
            cli_only: false,
        },
        GoldenQuery {
            query: "zilla",
            expected_canonical_id: "org.filezillaproject.Filezilla",
            cli_only: false,
        },
        // Typo rescue queries (7)
        GoldenQuery {
            query: "firfox",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "blnder",
            expected_canonical_id: "org.blender.Blender",
            cli_only: false,
        },
        GoldenQuery {
            query: "neovm",
            expected_canonical_id: "cli:neovim",
            cli_only: false,
        },
        GoldenQuery {
            query: "inkcape",
            expected_canonical_id: "org.inkscape.Inkscape",
            cli_only: false,
        },
        GoldenQuery {
            query: "obsidan",
            expected_canonical_id: "md.obsidian.Obsidian",
            cli_only: false,
        },
        GoldenQuery {
            query: "audacty",
            expected_canonical_id: "org.audacityteam.Audacity",
            cli_only: false,
        },
        GoldenQuery {
            query: "kdenlve",
            expected_canonical_id: "org.kde.kdenlive",
            cli_only: false,
        },
        // Operators & CLI filter queries (7)
        GoldenQuery {
            query: "bin:rg",
            expected_canonical_id: "cli:ripgrep",
            cli_only: false,
        },
        GoldenQuery {
            query: "bin:fd",
            expected_canonical_id: "cli:fd-find",
            cli_only: false,
        },
        GoldenQuery {
            query: "bin:jq",
            expected_canonical_id: "cli:jq",
            cli_only: false,
        },
        GoldenQuery {
            query: "verified:true firefox",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "flatpak:firefox",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "cve:CVE-2026-4242",
            expected_canonical_id: "org.mozilla.firefox",
            cli_only: false,
        },
        GoldenQuery {
            query: "tmux",
            expected_canonical_id: "cli:tmux",
            cli_only: true,
        },
    ];
    assert_eq!(
        golden.len(),
        60,
        "golden benchmark suite must contain exactly 60 queries"
    );

    // Warm SQLite page cache & prepared statement cache once before timing
    for g in golden {
        let filters = SearchFilters {
            cli_only: g.cli_only,
            limit: 10,
            ..Default::default()
        };
        let _ = engine
            .search(&db, g.query, &filters)
            .expect("warmup search");
    }

    let mut rr_sum = 0.0_f64;
    let mut latencies_ms = Vec::with_capacity(golden.len());
    let mut misses = Vec::new();

    for g in golden {
        let filters = SearchFilters {
            cli_only: g.cli_only,
            limit: 10,
            ..Default::default()
        };
        let t0 = Instant::now();
        let hits = engine.search(&db, g.query, &filters).expect("search");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        latencies_ms.push(elapsed_ms);

        // Verify cli_only filter strictly excludes Desktop apps when enabled
        if g.cli_only {
            assert!(
                hits.iter().all(|h| matches!(
                    h.app_kind,
                    AppKind::Console | AppKind::CliCurated | AppKind::CliTool
                )),
                "cli_only filter leaked non-CLI result for '{}'",
                g.query
            );
        }

        let rank = hits
            .iter()
            .take(5)
            .position(|h| h.canonical_id == g.expected_canonical_id)
            .map(|idx| idx + 1);

        if let Some(r) = rank {
            rr_sum += 1.0 / (r as f64);
        } else {
            let top3: Vec<&str> = hits
                .iter()
                .take(3)
                .map(|h| h.canonical_id.as_str())
                .collect();
            misses.push(format!(
                "query='{}' expected='{}' got={:?}",
                g.query, g.expected_canonical_id, top3
            ));
        }
    }

    let mrr5 = rr_sum / (golden.len() as f64);
    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let p50_ms = percentile(&latencies_ms, 0.50);
    let p95_ms = percentile(&latencies_ms, 0.95);
    let p99_ms = percentile(&latencies_ms, 0.99);
    let max_ms = latencies_ms.last().copied().unwrap_or(0.0);

    eprintln!(
        "[SEARCH BENCH 10k] apps={} pkgs={} bins={} | queries={} | MRR@5={:.4} | p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms | misses={}",
        stats.apps_count,
        stats.packages_count,
        stats.binaries_count,
        golden.len(),
        mrr5,
        p50_ms,
        p95_ms,
        p99_ms,
        max_ms,
        misses.len()
    );
    for m in &misses {
        eprintln!("  MISS: {m}");
    }

    assert!(
        mrr5 >= 0.94,
        "Golden MRR@5 regression: got {mrr5:.4}, required >= 0.94 (misses: {misses:?})"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            p50_ms < 3.0,
            "Release p50 latency regression: got {p50_ms:.3}ms, required < 3.0ms"
        );
        assert!(
            p99_ms < 10.0,
            "Release p99 latency regression: got {p99_ms:.3}ms, required < 10.0ms"
        );
    }

    #[cfg(debug_assertions)]
    {
        assert!(
            p50_ms < 25.0,
            "Debug p50 latency regression: got {p50_ms:.3}ms, required < 25.0ms"
        );
        assert!(
            p99_ms < 80.0,
            "Debug p99 latency regression: got {p99_ms:.3}ms, required < 80.0ms"
        );
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64) * p).ceil() as usize;
    let clamped = idx.saturating_sub(1).min(sorted.len() - 1);
    sorted[clamped]
}

// ============================================================================
// 2. Chaos: `tx_journal` Simulated `SIGKILL` Crash Recovery Across States & Boots
// ============================================================================

#[test]
fn chaos_tx_journal_sigkill_recovery_across_states_and_boots() {
    let tmp = TempDir::new().expect("tempdir");
    let paths = BorealPaths::from_root(tmp.path());

    let make_tx = |id: &str, state: TxState, cancellable: bool, boot: &str| TxRecord {
        tx_id: id.to_string(),
        created_at: 1_760_000_000,
        updated_at: 1_760_000_010,
        priority: 10,
        state,
        phase_cancellable: cancellable,
        backend: "dnf5".to_string(),
        operation: "upgrade".to_string(),
        scope: InstallScope::System,
        lane: if state == TxState::StagedReboot {
            UpdateLane::Lane2OfflineReboot
        } else {
            UpdateLane::Lane1Live
        },
        targets_json: r#"["org.mozilla.firefox"]"#.to_string(),
        resolved_plan_json: Some(r#"{"deltas":3}"#.to_string()),
        pre_snapshot_ref: Some("snap-001".to_string()),
        progress_pct: 55.0,
        bytes_done: 55_000,
        bytes_total: 100_000,
        retry_count: 0,
        error_code: None,
        error_detail: None,
        boot_id: boot.to_string(),
    };

    // Session 1: write mid-flight transactions & multi-step checkpoints, then abruptly drop (SIGKILL)
    {
        let db = StateDb::open(&paths).expect("open state db");
        let records = [
            make_tx(
                "tx-downloading-same-boot",
                TxState::Downloading,
                true,
                "boot-new",
            ),
            make_tx(
                "tx-downloading-old-boot",
                TxState::Downloading,
                true,
                "boot-old",
            ),
            make_tx("tx-staging-old-boot", TxState::Staging, true, "boot-old"),
            make_tx(
                "tx-committing-old-boot",
                TxState::Committing,
                false,
                "boot-old",
            ),
            make_tx(
                "tx-committing-same-boot",
                TxState::Committing,
                false,
                "boot-new",
            ),
            make_tx("tx-preflight", TxState::Preflight, true, "boot-old"),
            make_tx("tx-resolving", TxState::Resolving, true, "boot-old"),
            make_tx("tx-awaiting-auth", TxState::AwaitingAuth, true, "boot-old"),
            make_tx("tx-post-verify", TxState::PostVerify, false, "boot-old"),
            make_tx("tx-staged-reboot", TxState::StagedReboot, false, "boot-old"),
            make_tx("tx-queued", TxState::Queued, true, "boot-old"),
            make_tx("tx-committed", TxState::Committed, false, "boot-old"),
            make_tx("tx-canceled", TxState::Canceled, false, "boot-old"),
            make_tx("tx-failed", TxState::Failed, false, "boot-old"),
        ];
        for r in &records {
            db.enqueue_tx(r).expect("enqueue tx");
        }
        db.record_tx_step(&TxStepRecord {
            step_id: 0,
            tx_id: "tx-committing-old-boot".to_string(),
            seq: 1,
            step_kind: "snapshot_created".to_string(),
            state: "done".to_string(),
            checkpoint_json: Some(r#"{"snapshot_id":"snap-001"}"#.to_string()),
            updated_at: 1_760_000_005,
        })
        .expect("record step 1");
        db.record_tx_step(&TxStepRecord {
            step_id: 0,
            tx_id: "tx-committing-old-boot".to_string(),
            seq: 2,
            step_kind: "commit_phase".to_string(),
            state: "in_progress".to_string(),
            checkpoint_json: None,
            updated_at: 1_760_000_009,
        })
        .expect("record step 2");
        // Simulated SIGKILL: drop immediately without graceful shutdown
    }

    // Session 2: daemon restarts under `boot-new` and runs startup crash recovery
    let db = StateDb::open(&paths).expect("reopen state db after SIGKILL");
    let recovered = db
        .recover_interrupted_transactions("boot-new", 1_760_000_500)
        .expect("recover interrupted tx");
    assert_eq!(
        recovered.len(),
        9,
        "all 9 in-flight states (Downloading/Staging/Committing/Preflight/Resolving/AwaitingAuth/PostVerify) must recover"
    );

    // Cross-boot vs same-boot diagnostic accuracy
    let old_commit = db.get_tx("tx-committing-old-boot").unwrap().unwrap();
    assert_eq!(old_commit.state, TxState::InterruptedRecoverable);
    assert!(old_commit.phase_cancellable);
    assert_eq!(old_commit.error_code.as_deref(), Some("INTERRUPTED"));
    assert!(
        old_commit
            .error_detail
            .as_deref()
            .unwrap_or("")
            .contains("interrupted across reboot (previous boot boot-old)")
    );

    let same_dl = db.get_tx("tx-downloading-same-boot").unwrap().unwrap();
    assert_eq!(same_dl.state, TxState::InterruptedRecoverable);
    assert!(
        same_dl
            .error_detail
            .as_deref()
            .unwrap_or("")
            .contains("interrupted by daemon restart")
    );

    // `StagedReboot` MUST remain intact across reboot so post-boot verification can finalize it!
    let staged = db.list_staged_reboot_transactions().unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].tx_id, "tx-staged-reboot");
    assert_eq!(staged[0].state, TxState::StagedReboot);

    // Terminal & Queued states MUST remain untouched
    assert_eq!(
        db.get_tx("tx-queued").unwrap().unwrap().state,
        TxState::Queued
    );
    assert_eq!(
        db.get_tx("tx-committed").unwrap().unwrap().state,
        TxState::Committed
    );
    assert_eq!(
        db.get_tx("tx-canceled").unwrap().unwrap().state,
        TxState::Canceled
    );
    assert_eq!(
        db.get_tx("tx-failed").unwrap().unwrap().state,
        TxState::Failed
    );

    // Multi-step checkpoints survived crash intact
    let steps = db.list_tx_steps("tx-committing-old-boot").unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].step_kind, "snapshot_created");
    assert_eq!(steps[1].step_kind, "commit_phase");

    // Recovery is strictly idempotent
    let second_pass = db
        .recover_interrupted_transactions("boot-new", 1_760_000_600)
        .unwrap();
    assert!(second_pass.is_empty());
}

// ============================================================================
// 3. Chaos: `CatalogBuilder` Concurrent Reader + Aborted Sync Corruption Immunity
// ============================================================================

#[test]
fn chaos_catalog_builder_concurrent_reader_and_aborted_sync_immunity() {
    let tmp = TempDir::new().expect("tempdir");
    let paths = BorealPaths::from_root(tmp.path());

    // Build Generation 1 cleanly
    {
        let mut b1 = CatalogBuilder::begin(&paths).expect("begin gen 1");
        let app_id = b1
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: "org.mozilla.firefox".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Firefox".to_string(),
                name_norm: "firefox".to_string(),
                name_en: "Firefox".to_string(),
                summary: "Generation 1 stable Firefox".to_string(),
                summary_en: "Generation 1 stable Firefox".to_string(),
                description_md: None,
                developer_name: None,
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: Some("MPL-2.0".to_string()),
                is_foss: true,
                trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
                is_verified: true,
                verify_method: None,
                verify_detail: None,
                source_mask: source_bits::FLATPAK_FLATHUB,
                installed_mask: 0,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: vec!["WebBrowser".to_string()],
                keywords: vec!["browser".to_string()],
                oars_rating_json: None,
                popularity_score: 100.0,
                desktop_id: None,
                aliases: vec![],
                updated_at: 1_760_000_000,
            })
            .expect("insert gen1 app");
        b1.insert_package(&make_pkg(
            app_id,
            SourceKind::Flatpak,
            "flathub",
            "org.mozilla.firefox",
            false,
        ))
        .expect("insert gen1 pkg");
        let swap1 = b1.finish().expect("finish gen 1");
        assert_eq!(swap1.generation, 1);
    }

    // Spawn concurrent reader continuously querying Gen 1 while aborted Gen 2 + valid Gen 2 run
    let stop = Arc::new(AtomicBool::new(false));
    let reads_ok = Arc::new(AtomicUsize::new(0));
    let stop_bg = Arc::clone(&stop);
    let reads_bg = Arc::clone(&reads_ok);
    let paths_bg = paths.clone();

    let reader_handle = std::thread::spawn(move || {
        let reader = CatalogDb::open_current(&paths_bg).expect("open gen1 reader");
        assert_eq!(reader.generation(), Some(1));
        let engine = SearchEngine::new();
        while !stop_bg.load(AtomicOrdering::Relaxed) {
            let app = reader
                .get_app_by_canonical_id("org.mozilla.firefox")
                .expect("concurrent lookup must not fail")
                .expect("gen1 firefox must remain present");
            assert_eq!(app.summary, "Generation 1 stable Firefox");
            assert!(
                reader
                    .get_app_by_canonical_id("org.aborted.CorruptHalfWrite")
                    .expect("aborted lookup")
                    .is_none()
            );
            let hits = engine
                .search(&reader, "firefox", &SearchFilters::default())
                .expect("concurrent search must not fail");
            assert_eq!(hits[0].canonical_id, "org.mozilla.firefox");
            reads_bg.fetch_add(1, AtomicOrdering::Relaxed);
        }
    });

    // Ensure reader has executed active queries on Gen 1
    while reads_ok.load(AtomicOrdering::Relaxed) < 5 {
        std::thread::yield_now();
    }

    // Simulate 3 consecutive aborted syncs (dropped without calling `finish()`)
    for _ in 0..3 {
        let mut aborted = CatalogBuilder::begin(&paths).expect("begin aborted gen 2");
        assert_eq!(aborted.generation(), 2);
        aborted
            .insert_app(&AppRecord {
                app_id: 0,
                canonical_id: "org.aborted.CorruptHalfWrite".to_string(),
                app_kind: AppKind::Desktop,
                display_name: "Aborted".to_string(),
                name_norm: "aborted".to_string(),
                name_en: "Aborted".to_string(),
                summary: "Must never become visible".to_string(),
                summary_en: "Must never become visible".to_string(),
                description_md: None,
                developer_name: None,
                homepage_url: None,
                vcs_url: None,
                bugtracker_url: None,
                license_spdx: None,
                is_foss: true,
                trust_tier: TrustTier::Tier3CommunityPackaged,
                is_verified: false,
                verify_method: None,
                verify_detail: None,
                source_mask: 0,
                installed_mask: 0,
                has_update: false,
                has_security_update: false,
                icon_local_path: None,
                icon_remote_url: None,
                accent_color_hex: None,
                screenshots: vec![],
                categories: vec![],
                keywords: vec![],
                oars_rating_json: None,
                popularity_score: 0.0,
                desktop_id: None,
                aliases: vec![],
                updated_at: 0,
            })
            .expect("insert partial row");
        // Drop without finish() -> must remove partial file and leave Gen 1 untouched!
    }
    assert!(
        !paths.catalog_gen(2).exists(),
        "aborted gen2 must be cleaned up"
    );

    // Now perform a valid Gen 2 swap WHILE the Gen 1 reader thread still holds LOCK_SH!
    let mut b2 = CatalogBuilder::begin(&paths).expect("begin valid gen 2");
    b2.insert_app(&AppRecord {
        app_id: 0,
        canonical_id: "com.obsproject.Studio".to_string(),
        app_kind: AppKind::Desktop,
        display_name: "OBS Studio".to_string(),
        name_norm: "obs studio".to_string(),
        name_en: "OBS Studio".to_string(),
        summary: "Generation 2 OBS Studio".to_string(),
        summary_en: "Generation 2 OBS Studio".to_string(),
        description_md: None,
        developer_name: None,
        homepage_url: None,
        vcs_url: None,
        bugtracker_url: None,
        license_spdx: Some("GPL-2.0-or-later".to_string()),
        is_foss: true,
        trust_tier: TrustTier::Tier1OfficialOrVerifiedFoss,
        is_verified: true,
        verify_method: None,
        verify_detail: None,
        source_mask: source_bits::FLATPAK_FLATHUB,
        installed_mask: 0,
        has_update: false,
        has_security_update: false,
        icon_local_path: None,
        icon_remote_url: None,
        accent_color_hex: None,
        screenshots: vec![],
        categories: vec!["AudioVideo".to_string()],
        keywords: vec![],
        oars_rating_json: None,
        popularity_score: 90.0,
        desktop_id: None,
        aliases: vec![],
        updated_at: 1_760_000_000,
    })
    .expect("insert gen2 obs");
    let swap2 = b2.finish().expect("finish gen 2");
    assert_eq!(swap2.generation, 2);
    assert!(
        swap2.gc_removed_generations.is_empty(),
        "Gen 1 MUST NOT be unlinked while concurrent reader holds LOCK_SH"
    );
    assert!(paths.catalog_gen(1).exists());

    // Stop Gen 1 reader cleanly and assert zero panics + real concurrent read throughput
    stop.store(true, AtomicOrdering::Relaxed);
    reader_handle.join().expect("reader thread clean exit");
    assert!(reads_ok.load(AtomicOrdering::Relaxed) >= 5);

    // Gen 2 passes SQLite PRAGMA integrity_check cleanly
    let gen2_reader = CatalogDb::open_current(&paths).expect("open gen2");
    assert_eq!(gen2_reader.generation(), Some(2));
    let integrity: String = gen2_reader
        .connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("integrity_check");
    assert_eq!(integrity, "ok");
}

// ============================================================================
// 4. Security: Remote Blueprint Hostile Attack Suite
// ============================================================================

#[test]
fn security_remote_blueprint_hostile_attack_suite() {
    let base_bp = || Blueprint {
        schema_version: 1,
        name: "Baseline Safe Blueprint".to_string(),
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
        cli_tools: vec![BlueprintCliTool {
            name: "ripgrep".to_string(),
            atomic_backend: Some("homebrew".to_string()),
        }],
        appimages: vec![BlueprintAppImage {
            name: "SafeApp".to_string(),
            source: "https://example.org/releases/SafeApp.AppImage".to_string(),
            verify_sha256: true,
            update_strategy: Some("github-release".to_string()),
        }],
    };

    // Baseline safe blueprint MUST pass remote validation
    assert!(validate_blueprint(&base_bp(), BlueprintOrigin::RemoteUri).is_ok());

    // Attack 1: Disabling `verify_sha256` on AppImage
    let mut bp_no_sha = base_bp();
    bp_no_sha.appimages[0].verify_sha256 = false;
    assert!(matches!(
        validate_blueprint(&bp_no_sha, BlueprintOrigin::RemoteUri),
        Err(BlueprintError::SecurityViolation(_))
    ));

    // Attack 2: Non-HTTPS AppImage URLs (`http://`, `ftp://`, local file)
    for bad_url in [
        "http://evil.example/payload.AppImage",
        "ftp://evil.example/payload.AppImage",
        "/tmp/local.AppImage",
    ] {
        let mut bp_http = base_bp();
        bp_http.appimages[0].source = bad_url.to_string();
        assert!(
            matches!(
                validate_blueprint(&bp_http, BlueprintOrigin::RemoteUri),
                Err(BlueprintError::SecurityViolation(_))
            ),
            "expected SecurityViolation for AppImage source '{bad_url}'"
        );
    }

    // Attack 3: Dangerous static host filesystem permissions
    for bad_fs in ["host", "host:rw", "host-os", "host-os:rw", "host-etc", "/"] {
        let mut bp_fs = base_bp();
        bp_fs.apps[0]
            .permissions
            .filesystems
            .push(bad_fs.to_string());
        assert!(
            matches!(
                validate_blueprint(&bp_fs, BlueprintOrigin::RemoteUri),
                Err(BlueprintError::SecurityViolation(_))
            ),
            "expected SecurityViolation for filesystem '{bad_fs}'"
        );
    }

    // Attack 4: Dangerous escape-capable sockets (`system-bus`, `session-bus`)
    for bad_sock in ["system-bus", "session-bus"] {
        let mut bp_sock = base_bp();
        bp_sock.apps[0]
            .permissions
            .sockets
            .push(bad_sock.to_string());
        assert!(
            matches!(
                validate_blueprint(&bp_sock, BlueprintOrigin::RemoteUri),
                Err(BlueprintError::SecurityViolation(_))
            ),
            "expected SecurityViolation for socket '{bad_sock}'"
        );
    }

    // Attack 5: `--talk-name=org.freedesktop.Flatpak` D-Bus sandbox escape is caught by trust engine
    let (conf, holes) = classify_confinement(
        SourceKind::Flatpak,
        &[PermissionEntry {
            perm_category: "bus_talk".to_string(),
            perm_target: "org.freedesktop.Flatpak".to_string(),
            access_mode: "allow".to_string(),
            risk_tier: "moderate".to_string(),
            is_overridden: false,
            source: "static_manifest".to_string(),
        }],
        &[],
    );
    assert_eq!(conf, ConfinementTier::EscapeCapableSandbox);
    assert!(!holes.is_empty());

    // Attack 6: > 4 MiB YAML bomb MUST be rejected with BlueprintError::TooLarge
    let mut yaml_bomb = String::with_capacity(MAX_BLUEPRINT_YAML_BYTES + 1024);
    yaml_bomb.push_str("schema_version: 1\nname: Bomb\n# ");
    yaml_bomb.push_str(&"X".repeat(MAX_BLUEPRINT_YAML_BYTES + 256));
    assert!(matches!(
        from_yaml(&yaml_bomb),
        Err(BlueprintError::TooLarge)
    ));

    // Attack 7: Path traversal / flag injection in CLI or repository identifiers
    let mut bp_trav = base_bp();
    bp_trav.cli_tools[0].name = "../etc/passwd".to_string();
    assert!(matches!(
        validate_blueprint(&bp_trav, BlueprintOrigin::RemoteUri),
        Err(BlueprintError::Validation(_))
    ));

    // Tightening negations (`!host`, `!session-bus`) are SAFE and MUST remain allowed!
    let mut bp_tighten = base_bp();
    bp_tighten.apps[0]
        .permissions
        .filesystems
        .push("!host".to_string());
    bp_tighten.apps[0]
        .permissions
        .sockets
        .push("!session-bus".to_string());
    assert!(validate_blueprint(&bp_tighten, BlueprintOrigin::RemoteUri).is_ok());
}

// ============================================================================
// 5. `as_vercmp` Exhaustive Edge-Case & Monotonicity Stress Test
// ============================================================================

#[test]
fn vercmp_exhaustive_fedora_evr_edge_cases_and_monotonicity() {
    // Equivalence classes (must compare Equal)
    let equal_pairs = [
        ("0:1.2.3", "1.2.3"),
        ("00:1.0.0", "1.0.0"),
        ("01:2.0", "1:2.0"),
        ("v1.2.3", "1.2.3"),
        ("V1.2.3", "1.2.3"),
        ("1:v2.4.0-1.fc45", "1:2.4.0-1.fc45"),
        ("1.0.01", "1.0.1"),
        ("1.0.000", "1.0.0"),
    ];
    for (a, b) in equal_pairs {
        assert_eq!(vercmp(a, b), Ordering::Equal, "expected {a} == {b}");
        assert_eq!(vercmp(b, a), Ordering::Equal, "expected {b} == {a}");
    }

    // 100-digit arbitrary-precision integers (must never overflow u64/u128!)
    let huge_a = format!("1.{}{}", "9".repeat(99), "8");
    let huge_b = format!("1.{}{}", "9".repeat(99), "9");
    assert_eq!(vercmp(&huge_a, &huge_b), Ordering::Less);
    assert_eq!(vercmp(&huge_b, &huge_a), Ordering::Greater);

    // Strictly ascending chain of 34 real-world Fedora 45 & Flathub EVRs
    let chain = [
        "0.0.1~",
        "0.0.1~alpha1",
        "0.0.1~pre0",
        "0.0.1",
        "0.4.32-3.fc44",
        "0.4.32-3.fc45",
        "0.4.32-10.fc45",
        "1.0~",
        "1.0~alpha1-1.fc45",
        "1.0~beta2-1.fc45",
        "1.0~rc1-1.fc45",
        "1.0~rc2-1.fc45",
        "1.0",
        "1.0-1.fc44",
        "1.0-1.fc45",
        "1.0-2.fc45",
        "1.0-10.fc45",
        "1.0^git1",
        "1.0^git2",
        "1.0^20260101git000~pre",
        "1.0^20260101git000",
        "1.0^20260102gitabc",
        "1.0a",
        "1.0.1-1.fc45",
        "1.0.2-1.fc45",
        "1.0.10-f1",
        "1.0.10-f2",
        "6.14.0~rc7-1.fc45",
        "6.14.0-1.fc45",
        "6.14.2-300.fc45",
        "6.14.2-301.fc45",
        "135.0.1-1.fc45",
        "2026.11.16-3",
        "1:0.1-1.fc45",
        "2:0.0.1-1.fc45",
    ];

    // Verify reflexivity, antisymmetry, and complete O(N^3) strict transitivity
    for i in 0..chain.len() {
        assert_eq!(vercmp(chain[i], chain[i]), Ordering::Equal);
        for j in (i + 1)..chain.len() {
            assert_eq!(
                vercmp(chain[i], chain[j]),
                Ordering::Less,
                "monotonicity violation: expected {} < {}",
                chain[i],
                chain[j]
            );
            assert_eq!(
                vercmp(chain[j], chain[i]),
                Ordering::Greater,
                "antisymmetry violation: expected {} > {}",
                chain[j],
                chain[i]
            );
            for k in (j + 1)..chain.len() {
                assert_eq!(
                    vercmp(chain[i], chain[k]),
                    Ordering::Less,
                    "transitivity violation: {} < {} < {} failed",
                    chain[i],
                    chain[j],
                    chain[k]
                );
            }
        }
    }
}

// ============================================================================
// 6. Fluent I18n Pluralization (`en-US`, `es`, `ar`) & RTL Unicode Isolation
// ============================================================================

#[test]
fn i18n_fluent_plurals_and_rtl_bidi_isolation() {
    // Verify runtime loading from actual workspace `data/locales/` directory
    let locales_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/locales");
    let en = FluentBundle::load_from_dirs("en-US", &[locales_dir.as_path()]);
    let es = FluentBundle::load_from_dirs("es", &[locales_dir.as_path()]);
    let ar = FluentBundle::load_from_dirs("ar", &[locales_dir.as_path()]);

    // RTL detection
    for rtl in [
        "ar",
        "ar-SA",
        "ar_EG.UTF-8",
        "he",
        "he-IL",
        "fa",
        "fa-IR",
        "ur",
        "ur-PK",
    ] {
        assert!(is_rtl_locale(rtl), "expected {rtl} to be detected as RTL");
    }
    for ltr in ["en-US", "es", "es-ES", "fr", "de", "C", "POSIX"] {
        assert!(!is_rtl_locale(ltr), "expected {ltr} to be detected as LTR");
    }
    assert!(!en.is_rtl());
    assert!(!es.is_rtl());
    assert!(ar.is_rtl());

    // Arabic CLDR plural category coverage
    assert_eq!(plural_category("ar", 0), PluralCategory::Zero);
    assert_eq!(plural_category("ar", 1), PluralCategory::One);
    assert_eq!(plural_category("ar", 2), PluralCategory::Two);
    assert_eq!(plural_category("ar", 3), PluralCategory::Few);
    assert_eq!(plural_category("ar", 10), PluralCategory::Few);
    assert_eq!(plural_category("ar", 11), PluralCategory::Many);
    assert_eq!(plural_category("ar", 99), PluralCategory::Many);
    assert_eq!(plural_category("ar", 100), PluralCategory::Other);
    assert_eq!(plural_category("ar", 101), PluralCategory::Other);

    // Pluralized message verification across en-US, es, ar
    assert_eq!(
        en.format("updates-available", &[("count", 0.into())]),
        "System is up to date"
    );
    assert_eq!(
        en.format("updates-available", &[("count", 1.into())]),
        "1 update available"
    );
    assert_eq!(
        en.format("updates-available", &[("count", 5.into())]),
        "5 updates available"
    );

    assert_eq!(
        es.format("updates-available", &[("count", 0.into())]),
        "El sistema está actualizado"
    );
    assert_eq!(
        es.format("updates-available", &[("count", 1.into())]),
        "1 actualización disponible"
    );
    assert_eq!(
        es.format("updates-available", &[("count", 5.into())]),
        "5 actualizaciones disponibles"
    );

    assert_eq!(
        ar.format("updates-available", &[("count", 0.into())]),
        "النظام محدّث بالكامل"
    );
    assert_eq!(
        ar.format("updates-available", &[("count", 1.into())]),
        "تحديث واحد متاح"
    );
    assert_eq!(
        ar.format("updates-available", &[("count", 2.into())]),
        "تحديثان متاحان"
    );
    assert_eq!(
        ar.format("updates-available", &[("count", 5.into())]),
        "5 تحديثات متاحة"
    );
    assert_eq!(
        ar.format("updates-available", &[("count", 25.into())]),
        "25 تحديثاً متاحاً"
    );
    assert_eq!(
        ar.format("updates-available", &[("count", 100.into())]),
        "100 تحديث متاح"
    );

    // RTL Unicode LRI/PDI (`\u{2066}` .. `\u{2069}`) isolation for CLI commands, NEVRAs, paths, SHA-256
    let tokens = [
        "boreal blueprint apply --dry-run /etc/boreal/dev.yaml",
        "kernel-core-6.14.2-300.fc45.x86_64",
        "/var/lib/flatpak/overrides/org.mozilla.firefox",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    ];
    for tok in tokens {
        let iso = isolate_ltr(tok);
        assert!(iso.starts_with(LRI), "missing leading LRI on {tok}");
        assert!(iso.ends_with(PDI), "missing trailing PDI on {tok}");
        assert_eq!(&iso[LRI.len_utf8()..iso.len() - PDI.len_utf8()], tok);

        let fsi = isolate_first_strong(tok);
        assert!(fsi.starts_with('\u{2068}'));
        assert!(fsi.ends_with(PDI));
    }

    // Trojan Source / stray RLO bidi control injection MUST be stripped inside `isolate_ltr`
    let malicious = "app\u{202E}txt.exe";
    let safe = isolate_ltr(malicious);
    assert!(!safe.contains('\u{202E}'));
    assert_eq!(safe, format!("{LRI}apptxt.exe{PDI}"));

    // Arabic formatted command hint wraps LTR command in LRI..PDI
    let ar_cmd = ar.format(
        "cli-command-hint",
        &[("cmd", FluentValue::ltr("boreal search bin:rg"))],
    );
    assert!(ar_cmd.contains(&format!("{LRI}boreal search bin:rg{PDI}")));

    // Locale-aware byte formatting
    assert_eq!(format_bytes_localized(2_621_440, "en-US"), "2.5 MiB");
    assert_eq!(format_bytes_localized(2_621_440, "es"), "2,5 MiB");
    assert_eq!(
        format_bytes_localized(2_621_440, "ar"),
        format!("{LRI}2.5 MiB{PDI}")
    );
}

// ============================================================================
// 7. Security: Anti-Paradox Law Exhaustive Matrix
// ============================================================================

#[test]
fn security_anti_paradox_law_exhaustive_matrix() {
    let all_sources = [
        SourceKind::Flatpak,
        SourceKind::Rpm,
        SourceKind::RpmOstree,
        SourceKind::Bootc,
        SourceKind::Homebrew,
        SourceKind::Distrobox,
        SourceKind::AppImage,
    ];

    let perm = |cat: &str, target: &str, mode: &str, risk: &str, src: &str| PermissionEntry {
        perm_category: cat.to_string(),
        perm_target: target.to_string(),
        access_mode: mode.to_string(),
        risk_tier: risk.to_string(),
        is_overridden: src == "flatpak_override",
        source: src.to_string(),
    };

    let non_escape_perms = [
        perm("socket", "wayland", "allow", "safe", "static_manifest"),
        perm("socket", "pulseaudio", "allow", "safe", "static_manifest"),
        perm("socket", "pipewire", "allow", "safe", "static_manifest"),
        perm("device", "dri", "allow", "safe", "static_manifest"),
        perm("share", "ipc", "allow", "safe", "static_manifest"),
        perm("share", "network", "allow", "moderate", "static_manifest"),
        perm(
            "filesystem",
            "xdg-download",
            "allow",
            "moderate",
            "static_manifest",
        ),
        perm(
            "filesystem",
            "xdg-videos:ro",
            "ro",
            "moderate",
            "static_manifest",
        ),
        perm("filesystem", "home", "allow", "elevated", "static_manifest"),
        perm("filesystem", "host:ro", "ro", "elevated", "static_manifest"),
        perm("socket", "x11", "allow", "elevated", "static_manifest"),
        perm(
            "socket",
            "fallback-x11",
            "allow",
            "moderate",
            "static_manifest",
        ),
        perm("socket", "ssh-auth", "allow", "elevated", "static_manifest"),
        perm("device", "all", "allow", "elevated", "static_manifest"),
        perm(
            "bus_talk",
            "org.freedesktop.Notifications",
            "allow",
            "safe",
            "static_manifest",
        ),
        perm(
            "bus_talk",
            "org.freedesktop.secrets",
            "allow",
            "elevated",
            "static_manifest",
        ),
        perm(
            "portal",
            "org.freedesktop.portal.FileChooser",
            "allow",
            "safe",
            "portal_runtime",
        ),
    ];

    let escape_perms = [
        perm("filesystem", "host", "allow", "escape", "static_manifest"),
        perm(
            "filesystem",
            "host:rw",
            "allow",
            "elevated",
            "static_manifest",
        ),
        perm(
            "filesystem",
            "host-os",
            "allow",
            "elevated",
            "static_manifest",
        ),
        perm(
            "socket",
            "session-bus",
            "allow",
            "escape",
            "static_manifest",
        ),
        perm("socket", "system-bus", "allow", "escape", "static_manifest"),
        perm(
            "bus_talk",
            "org.freedesktop.Flatpak",
            "allow",
            "moderate",
            "static_manifest",
        ),
        perm(
            "bus_talk",
            "org.freedesktop.systemd1",
            "allow",
            "moderate",
            "static_manifest",
        ),
        perm(
            "bus_own",
            "org.freedesktop.DBus",
            "allow",
            "moderate",
            "static_manifest",
        ),
        perm("bus_talk", "*", "allow", "moderate", "static_manifest"),
    ];

    // 1. Exhaustive `(SourceKind, PermissionEntry)` matrix
    for source in all_sources {
        for p in non_escape_perms.iter().chain(escape_perms.iter()) {
            let (tier, _) = classify_confinement(source, std::slice::from_ref(p), &[]);
            if source != SourceKind::Flatpak {
                assert_eq!(
                    tier,
                    ConfinementTier::UnsandboxedHost,
                    "Non-Flatpak {source:?} MUST always classify as UnsandboxedHost even with {p:?}"
                );
            } else {
                // Anti-Paradox Law: NO unsandboxed host package EVER outranks ANY Flatpak!
                assert!(
                    tier > ConfinementTier::UnsandboxedHost,
                    "Flatpak with {p:?} must outrank UnsandboxedHost, got {tier:?}"
                );
            }
        }
    }

    // 2. Every non-escape Flatpak strictly outranks EscapeCapableSandbox AND UnsandboxedHost
    for p in &non_escape_perms {
        let (tier, _) = classify_confinement(SourceKind::Flatpak, std::slice::from_ref(p), &[]);
        assert!(
            tier >= ConfinementTier::ScopedSandboxBroad,
            "Non-escape Flatpak perm {p:?} must be >= ScopedSandboxBroad, got {tier:?}"
        );
        assert!(tier > ConfinementTier::EscapeCapableSandbox);
        assert!(tier > ConfinementTier::UnsandboxedHost);
    }

    // 3. Every escape Flatpak classifies strictly as EscapeCapableSandbox (> UnsandboxedHost)
    for p in &escape_perms {
        let (tier, holes) = classify_confinement(SourceKind::Flatpak, std::slice::from_ref(p), &[]);
        assert_eq!(
            tier,
            ConfinementTier::EscapeCapableSandbox,
            "Escape perm {p:?} must classify as EscapeCapableSandbox, got {tier:?}"
        );
        assert!(
            !holes.is_empty(),
            "Escape perm {p:?} must emit human-readable hole"
        );
    }

    // 4. Monotonicity: adding any static `allow` permission NEVER improves confinement,
    //    and adding a user `flatpak_override` `deny` NEVER weakens confinement!
    for base in &non_escape_perms {
        let (base_tier, _) =
            classify_confinement(SourceKind::Flatpak, std::slice::from_ref(base), &[]);
        for extra in non_escape_perms.iter().chain(escape_perms.iter()) {
            let combined = [base.clone(), extra.clone()];
            let (combined_tier, _) = classify_confinement(SourceKind::Flatpak, &combined, &[]);
            assert!(
                combined_tier <= base_tier,
                "Adding static allow {extra:?} to {base:?} improved tier {base_tier:?} -> {combined_tier:?}"
            );
        }

        // User deny override for the base permission strictly tightens or preserves confinement
        let deny = perm(
            &base.perm_category,
            &base.perm_target,
            "deny",
            "safe",
            "flatpak_override",
        );
        let (denied_tier, _) =
            classify_confinement(SourceKind::Flatpak, &[base.clone(), deny], &[]);
        assert!(
            denied_tier >= base_tier,
            "Denying {base:?} via flatpak_override weakened tier {base_tier:?} -> {denied_tier:?}"
        );
    }
}
