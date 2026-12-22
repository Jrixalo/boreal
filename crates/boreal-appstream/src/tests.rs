// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use boreal_core::{AppKind, InstallScope, SourceKind};
use flate2::Compression;
use flate2::write::GzEncoder;
use tempfile::TempDir;

use crate::discovery::{
    discover_all_catalogs, discover_flatpak_catalogs_in, discover_rpm_catalogs_in,
    fingerprint_file, quick_stat_changed,
};
use crate::overlay::{
    load_cli_overlay, load_cli_overlay_with_user_override, load_curated_tab_file,
    load_curated_tabs_dir, load_id_equivalences, parse_cli_overlay_toml, parse_curated_tab_yaml,
};
use crate::parser::{
    IconKind, LocaleChain, MAX_NESTING_DEPTH, MAX_TEXT_NODE_BYTES, MergeKind, ParseOptions,
    apply_merges, parse_catalog_file, parse_catalog_str,
};

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("data")
}

#[test]
fn locale_chain_parsing_and_ranking() {
    let en_us = LocaleChain::from_locale("en_US.UTF-8");
    assert_eq!(en_us.tags(), &["en_US", "en", "C"]);
    assert_eq!(en_us.rank(Some("en_US")), Some(0));
    assert_eq!(en_us.rank(Some("en-US")), Some(0));
    assert_eq!(en_us.rank(Some("en")), Some(1));
    assert_eq!(en_us.rank(None), Some(2));
    assert_eq!(en_us.rank(Some("C")), Some(2));
    assert_eq!(en_us.rank(Some("ar")), None);
    assert_eq!(en_us.rank(Some("en-GB")), None);

    let fr = LocaleChain::from_locale("fr-FR@euro");
    assert_eq!(fr.tags(), &["fr_FR", "fr", "C"]);
    assert_eq!(fr.rank(Some("fr_FR")), Some(0));
    assert_eq!(fr.rank(Some("fr")), Some(1));
    assert_eq!(fr.rank(None), Some(2));
    assert_eq!(fr.rank(Some("de")), None);

    let c = LocaleChain::from_locale("POSIX");
    assert_eq!(c.tags(), &["C"]);
    assert_eq!(c.rank(None), Some(0));
    assert_eq!(c.rank(Some("en")), None);
}

#[test]
fn out_of_order_xml_lang_gimp_arabic_first_regression() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.8" origin="flatpak">
  <component type="desktop-application">
    <id>org.gimp.GIMP</id>
    <name xml:lang="ar">برنامج جنو لمعالجة الصور</name>
    <name xml:lang="ast">Programa de Manipulación d&apos;Imaxe GNU</name>
    <name>GNU Image Manipulation Program</name>
    <name xml:lang="en-GB">GNU Image Manipulation Program (UK)</name>
    <name xml:lang="fr">Éditeur d’image GIMP</name>
    <summary xml:lang="ar">إنشاء الصور وتحريرها</summary>
    <summary>Create images &amp; edit photographs</summary>
    <summary xml:lang="fr">Créer des images et modifier des photographies</summary>
    <developer>
      <name xml:lang="ar">فريق جيمب</name>
      <name>The GIMP Team</name>
      <name xml:lang="fr">L&apos;équipe GIMP</name>
    </developer>
  </component>
</components>"#;

    // With en_US: must resolve untagged English, NEVER Arabic!
    let opts_en = ParseOptions {
        origin: "flathub".into(),
        source_kind: SourceKind::Flatpak,
        scope: InstallScope::System,
        locale: LocaleChain::from_locale("en_US.UTF-8"),
    };
    let parsed_en = parse_catalog_str(xml, &opts_en).unwrap();
    assert_eq!(parsed_en.components.len(), 1);
    let gimp = &parsed_en.components[0];
    assert_eq!(gimp.origin, "flathub"); // Never XML origin="flatpak"!
    assert_eq!(gimp.kind, AppKind::Desktop);
    assert_eq!(gimp.name, "GNU Image Manipulation Program");
    assert_eq!(gimp.name_en, "GNU Image Manipulation Program");
    assert_eq!(gimp.summary, "Create images & edit photographs");
    assert_eq!(gimp.summary_en, "Create images & edit photographs");
    assert_eq!(gimp.developer_name.as_deref(), Some("The GIMP Team"));

    // With fr_FR: localized display name resolves French while name_en stays untagged English!
    let opts_fr = ParseOptions {
        locale: LocaleChain::from_locale("fr_FR.UTF-8"),
        ..opts_en
    };
    let parsed_fr = parse_catalog_str(xml, &opts_fr).unwrap();
    let gimp_fr = &parsed_fr.components[0];
    assert_eq!(gimp_fr.name, "Éditeur d’image GIMP");
    assert_eq!(gimp_fr.name_en, "GNU Image Manipulation Program");
    assert_eq!(
        gimp_fr.summary,
        "Créer des images et modifier des photographies"
    );
    assert_eq!(gimp_fr.summary_en, "Create images & edit photographs");
    assert_eq!(gimp_fr.developer_name.as_deref(), Some("L'équipe GIMP"));
}

#[test]
fn two_pass_merge_append_replace_remove_without_phantoms() {
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components origin="fedora">
  <component type="desktop">
    <id>app.drey.Dialect.desktop</id>
    <pkgname>dialect</pkgname>
    <name>Dialect</name>
    <summary>Translate between languages</summary>
    <categories><category>Utility</category></categories>
  </component>
  <component type="desktop">
    <id>org.example.Legacy</id>
    <name>Old Name</name>
    <summary>Old Summary</summary>
  </component>
  <component type="desktop">
    <id>org.example.DropMe</id>
    <name>Drop Me</name>
  </component>
</components>"#;

    let merge_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components>
  <component merge="append">
    <id>app.drey.Dialect</id>
    <custom>
      <value key="GnomeSoftware::FeatureTile">True</value>
    </custom>
    <kudos>
      <kudo>GnomeSoftware::popular</kudo>
    </kudos>
    <categories>
      <category>Featured</category>
    </categories>
  </component>
  <component merge="append">
    <id>org.example.PhantomNotInstalled</id>
    <categories><category>Featured</category></categories>
  </component>
  <component merge="replace">
    <id>org.example.Legacy</id>
    <name>New Name</name>
    <summary>Updated Summary</summary>
  </component>
  <component merge="remove">
    <id>org.example.DropMe</id>
  </component>
</components>"#;

    let opts = ParseOptions {
        origin: "fedora".into(),
        ..Default::default()
    };
    let mut base = parse_catalog_str(base_xml, &opts).unwrap();
    let overlay = parse_catalog_str(merge_xml, &opts).unwrap();

    assert_eq!(base.components.len(), 3);
    assert_eq!(overlay.components.len(), 0);
    assert_eq!(overlay.merges.len(), 4);
    assert_eq!(overlay.merges[0].merge_kind, MergeKind::Append);
    assert_eq!(overlay.merges[2].merge_kind, MergeKind::Replace);
    assert_eq!(overlay.merges[3].merge_kind, MergeKind::Remove);

    let stats = apply_merges(&mut base.components, &overlay.merges);
    assert_eq!(stats.appended, 1);
    assert_eq!(stats.replaced, 1);
    assert_eq!(stats.removed, 1);
    assert_eq!(stats.unmatched, 1);

    // Phantom entry MUST NOT be added; DropMe MUST be removed -> 2 remaining
    assert_eq!(base.components.len(), 2);
    assert!(
        base.components
            .iter()
            .all(|c| c.id != "org.example.PhantomNotInstalled" && c.id != "org.example.DropMe")
    );

    let dialect = base
        .components
        .iter()
        .find(|c| c.canonical_id() == "app.drey.Dialect")
        .unwrap();
    assert!(dialect.is_featured());
    assert!(dialect.is_popular());
    assert!(dialect.categories.contains(&"Utility".to_string()));
    assert!(dialect.categories.contains(&"Featured".to_string()));

    let legacy = base
        .components
        .iter()
        .find(|c| c.id == "org.example.Legacy")
        .unwrap();
    assert_eq!(legacy.name, "New Name");
    assert_eq!(legacy.summary, "Updated Summary");
}

#[test]
fn description_html_markdown_and_entity_unescaping() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components>
  <component type="console-application">
    <id>org.example.RichCli</id>
    <name>Rich &amp; Fast CLI</name>
    <summary>Search &lt;fast&gt; with &quot;regex&quot; &apos;n&apos; joy&#x21;</summary>
    <description>
      <heading>Overview &amp; Highlights</heading>
      <p>Use <em>blazing</em> fast <code>rg --json &amp;&amp; jq</code> on Fedora.</p>
      <p xml:lang="fr">Utilisez <em>ultra</em> rapide <code>rg</code> sur Fedora.</p>
      <ul>
        <li>Supports <em>UTF-8</em> &amp; entities&#39; decoding</li>
        <li xml:lang="de">Ignoriert in en_US</li>
        <li>Handles <code>&lt;tag&gt;</code> safely</li>
      </ul>
      <ol>
        <li>First step</li>
        <li>Second step</li>
      </ol>
    </description>
    <description xml:lang="es">
      <p>Descripción en español ignorada en en_US.</p>
    </description>
  </component>
</components>"#;

    let parsed = parse_catalog_str(xml, &ParseOptions::default()).unwrap();
    assert_eq!(parsed.components.len(), 1);
    let comp = &parsed.components[0];
    assert_eq!(comp.kind, AppKind::Console);
    assert_eq!(comp.name, "Rich & Fast CLI");
    assert_eq!(comp.summary, "Search <fast> with \"regex\" 'n' joy!");

    let md = comp.description_md.as_deref().unwrap();
    assert!(md.contains("### Overview & Highlights"), "md was:\n{md}");
    assert!(
        md.contains("Use *blazing* fast `rg --json && jq` on Fedora."),
        "md was:\n{md}"
    );
    assert!(
        md.contains("- Supports *UTF-8* & entities' decoding"),
        "md was:\n{md}"
    );
    assert!(md.contains("- Handles `<tag>` safely"), "md was:\n{md}");
    assert!(md.contains("1. First step"), "md was:\n{md}");
    assert!(md.contains("2. Second step"), "md was:\n{md}");
    assert!(!md.contains("Utilisez"), "French <p> leaked into en_US");
    assert!(!md.contains("Ignoriert"), "German <li> leaked into en_US");
    assert!(!md.contains("español"), "Spanish <description> leaked");

    // Verify per-element xml:lang="fr" works when active locale is fr_FR
    let opts_fr = ParseOptions {
        locale: LocaleChain::from_locale("fr_FR"),
        ..Default::default()
    };
    let parsed_fr = parse_catalog_str(xml, &opts_fr).unwrap();
    let md_fr = parsed_fr.components[0].description_md.as_deref().unwrap();
    assert!(md_fr.contains("Utilisez *ultra* rapide `rg` sur Fedora."));
    assert!(
        parsed_fr.components[0]
            .description_en_md
            .as_deref()
            .unwrap()
            .contains("Use *blazing* fast")
    );
}

#[test]
fn full_metadata_extraction_and_compression_formats() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.8" origin="flatpak">
  <component type="desktop-application">
    <id>org.mozilla.firefox</id>
    <pkgname>firefox</pkgname>
    <name>Firefox</name>
    <summary>Fast, Private &amp; Safe Web Browser</summary>
    <developer_name>Mozilla</developer_name>
    <project_license>MPL-2.0</project_license>
    <metadata_license>CC0-1.0</metadata_license>
    <url type="homepage">https://www.mozilla.org/firefox/</url>
    <url type="bugtracker">https://bugzilla.mozilla.org/</url>
    <url type="vcs-browser">https://hg.mozilla.org/mozilla-central/</url>
    <url type="donation">https://donate.mozilla.org/</url>
    <launchable type="desktop-id">org.mozilla.firefox.desktop</launchable>
    <provides>
      <binary>firefox</binary>
      <id>firefox.desktop</id>
    </provides>
    <replaces>
      <id>org.mozilla.Firefox</id>
    </replaces>
    <categories>
      <category>Network</category>
      <category>WebBrowser</category>
    </categories>
    <keywords>
      <keyword>browser</keyword>
      <keyword xml:lang="ar">متصفح</keyword>
      <keyword>web</keyword>
    </keywords>
    <icon type="cached" width="64" height="64">org.mozilla.firefox.png</icon>
    <icon type="cached" width="128" height="128" scale="2">org.mozilla.firefox.png</icon>
    <icon type="remote" width="128" height="128">https://dl.flathub.org/repo/appstream/x86_64/icons/128x128/org.mozilla.firefox.png</icon>
    <icon type="stock">firefox</icon>
    <screenshots>
      <screenshot type="default">
        <caption>Main browser window</caption>
        <caption xml:lang="de">Hauptfenster</caption>
        <image type="source" width="1600" height="900">https://example.org/ff-full.png</image>
        <image type="thumbnail" width="752" height="423">https://example.org/ff-752.png</image>
      </screenshot>
    </screenshots>
    <releases>
      <release version="162.0.2" timestamp="1797552000">
        <description><p>Security &amp; stability fixes.</p></description>
        <url>https://www.mozilla.org/releases/162.0.2/</url>
      </release>
    </releases>
    <content_rating type="oars-1.1">
      <content_attribute id="social-info">mild</content_attribute>
    </content_rating>
    <custom>
      <value key="flathub::verification::verified">true</value>
      <value key="flathub::verification::method">manual</value>
      <value key="flathub::manifest">https://hg.mozilla.org/mozilla-central/file/tip/browser/installer/linux/app/flatpak</value>
      <value key="flathub::direct_upload">true</value>
      <value key="flathub::build::build_log_url">https://firefox-ci.example/log</value>
      <value key="GnomeSoftware::key-colors">[(230, 96, 0), (0, 0, 0)]</value>
      <value key="X-Flatpak-Tags">browser;wayland</value>
      <value key="GnomeSoftware::FeatureTile">True</value>
      <value key="GnomeSoftware::popular">true</value>
    </custom>
    <bundle type="flatpak" runtime="org.freedesktop.Platform/x86_64/25.08" sdk="org.freedesktop.Sdk/x86_64/25.08">app/org.mozilla.firefox/x86_64/stable</bundle>
  </component>
  <component type="addon"><id>org.example.Addon</id><name>Addon</name></component>
  <component type="font"><id>org.example.Font</id><name>Font</name></component>
  <component type="inputmethod"><id>org.example.IME</id><name>IME</name></component>
  <component type="shell-extension"><id>org.example.ShellExt</id><name>Ext</name></component>
  <component type="runtime"><id>org.freedesktop.Platform</id><name>Platform</name></component>
</components>"#;

    let tmp = TempDir::new().unwrap();
    let plain_path = tmp.path().join("appstream.xml");
    let gz_path = tmp.path().join("appstream.xml.gz");
    let zst_path = tmp.path().join("appstream.xml.zst");

    fs::write(&plain_path, xml.as_bytes()).unwrap();
    {
        let mut enc = GzEncoder::new(fs::File::create(&gz_path).unwrap(), Compression::fast());
        enc.write_all(xml.as_bytes()).unwrap();
        enc.finish().unwrap();
    }
    {
        let mut enc =
            zstd::stream::write::Encoder::new(fs::File::create(&zst_path).unwrap(), 1).unwrap();
        enc.write_all(xml.as_bytes()).unwrap();
        enc.finish().unwrap();
    }

    let opts = ParseOptions {
        origin: "flathub".into(),
        source_kind: SourceKind::Flatpak,
        scope: InstallScope::System,
        locale: LocaleChain::from_locale("en_US"),
    };

    for path in [&plain_path, &gz_path, &zst_path] {
        let parsed = parse_catalog_file(path, &opts).unwrap();
        assert_eq!(parsed.components.len(), 6);
        assert_eq!(parsed.skipped_malformed, 0);

        let ff = &parsed.components[0];
        assert_eq!(ff.id, "org.mozilla.firefox");
        assert_eq!(ff.kind, AppKind::Desktop);
        assert_eq!(ff.origin, "flathub");
        assert_eq!(ff.pkgnames, vec!["firefox"]);
        assert_eq!(ff.desktop_id(), Some("org.mozilla.firefox.desktop"));
        assert_eq!(ff.provides.binaries, vec!["firefox"]);
        assert_eq!(ff.provides.ids, vec!["firefox.desktop"]);
        assert_eq!(ff.replaces, vec!["org.mozilla.Firefox"]);
        assert_eq!(
            ff.urls.homepage.as_deref(),
            Some("https://www.mozilla.org/firefox/")
        );
        assert_eq!(
            ff.urls.bugtracker.as_deref(),
            Some("https://bugzilla.mozilla.org/")
        );
        assert_eq!(
            ff.urls.vcs_browser.as_deref(),
            Some("https://hg.mozilla.org/mozilla-central/")
        );
        assert_eq!(
            ff.urls.donation.as_deref(),
            Some("https://donate.mozilla.org/")
        );
        assert_eq!(ff.project_license.as_deref(), Some("MPL-2.0"));
        assert_eq!(ff.keywords, vec!["browser", "web"]);
        assert_eq!(ff.icons.len(), 4);
        assert_eq!(ff.icons[0].kind, IconKind::Cached);
        assert_eq!(ff.icons[1].scale, Some(2));
        assert_eq!(ff.icons[2].kind, IconKind::Remote);
        assert_eq!(ff.icons[3].kind, IconKind::Stock);
        assert_eq!(ff.screenshots.len(), 1);
        assert_eq!(ff.screenshots[0].width, Some(1600));
        assert_eq!(ff.screenshots[0].height, Some(900));
        assert_eq!(
            ff.screenshots[0].thumb_url.as_deref(),
            Some("https://example.org/ff-752.png")
        );
        assert_eq!(
            ff.screenshots[0].caption.as_deref(),
            Some("Main browser window")
        );
        assert_eq!(ff.releases.len(), 1);
        assert_eq!(ff.releases[0].version, "162.0.2");
        assert_eq!(ff.releases[0].timestamp, Some(1_797_552_000));
        assert_eq!(
            ff.releases[0].description_md.as_deref(),
            Some("Security & stability fixes.")
        );
        let cr = ff.content_rating.as_ref().unwrap();
        assert_eq!(cr.rating_type, "oars-1.1");
        assert_eq!(
            cr.attributes.get("social-info").map(String::as_str),
            Some("mild")
        );
        assert!(ff.is_flathub_verified());
        assert!(ff.flathub_direct_upload());
        assert!(ff.flathub_manifest().is_some());
        assert_eq!(
            ff.flathub_build_log_url(),
            Some("https://firefox-ci.example/log")
        );
        assert_eq!(ff.accent_color_hex().as_deref(), Some("#e66000"));
        assert!(ff.is_featured());
        assert!(ff.is_popular());
        assert!(ff.flatpak_tags().contains(&"wayland"));
        let bundle = ff.bundle.as_ref().unwrap();
        assert_eq!(bundle.ref_string, "app/org.mozilla.firefox/x86_64/stable");
        assert_eq!(
            bundle.runtime.as_deref(),
            Some("org.freedesktop.Platform/x86_64/25.08")
        );

        assert_eq!(parsed.components[1].kind, AppKind::Addon);
        assert_eq!(parsed.components[2].kind, AppKind::Font);
        assert_eq!(parsed.components[3].kind, AppKind::Inputmethod);
        assert_eq!(parsed.components[4].kind, AppKind::ShellExtension);
        assert_eq!(parsed.components[5].kind, AppKind::Runtime);
    }
}

#[test]
fn hostile_xml_depth_size_dtd_and_malformed_recovery() {
    let deep_open = "<a>".repeat(MAX_NESTING_DEPTH + 4);
    let deep_close = "</a>".repeat(MAX_NESTING_DEPTH + 4);
    let huge_text = "A".repeat(MAX_TEXT_NODE_BYTES + 1024);

    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE components [
  <!ENTITY lol "lol">
  <!ENTITY lol1 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
  <!ENTITY lol2 "&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;">
]>
<components>
  <component type="desktop">
    <id>org.example.First</id>
    <name>First &lol2;</name>
  </component>
  <component type="desktop">
    <id>org.example.TooDeep</id>
    <name>Deep</name>
    <extra>{deep_open}boom{deep_close}</extra>
  </component>
  <component type="desktop">
    <id>org.example.TooBig</id>
    <name>Big</name>
    <summary>{huge_text}</summary>
  </component>
  <component type="desktop">
    <id>org.example.BadClose</id>
    <name>Broken</wrong>
  </component>
  <component type="desktop">
    <id>org.example.LastSurvivor</id>
    <name>Last Survivor</name>
    <summary>Cleanly parsed after hostile entries</summary>
  </component>
</components>"#
    );

    let parsed = parse_catalog_str(&xml, &ParseOptions::default()).unwrap();
    assert_eq!(parsed.skipped_malformed, 3);
    assert_eq!(parsed.components.len(), 2);
    assert_eq!(parsed.components[0].id, "org.example.First");
    // Custom DTD entity MUST NOT expand!
    assert_eq!(parsed.components[0].name, "First &lol2;");
    assert_eq!(parsed.components[1].id, "org.example.LastSurvivor");
    assert_eq!(parsed.components[1].name, "Last Survivor");
}

#[test]
fn discovery_rpm_and_flatpak_ostree_plus_oci_layouts() {
    let tmp = TempDir::new().unwrap();
    let rpm_xml_dir = tmp.path().join("swcatalog/xml");
    let rpm_icon_128 = tmp.path().join("swcatalog/icons/fedora/128x128");
    fs::create_dir_all(&rpm_xml_dir).unwrap();
    fs::create_dir_all(&rpm_icon_128).unwrap();
    fs::write(
        rpm_xml_dir.join("fedora.xml"),
        "<components><component type=\"desktop\"><id>org.test.A</id><name>A</name></component></components>",
    )
    .unwrap();
    fs::write(rpm_icon_128.join("org.test.A.png"), b"png").unwrap();

    // Flatpak OSTree layout (flathub with active/)
    let fp_root = tmp.path().join("flatpak/appstream");
    let flathub_active = fp_root.join("flathub/x86_64/active");
    let flathub_icons = flathub_active.join("icons/128x128");
    fs::create_dir_all(&flathub_icons).unwrap();
    fs::write(
        flathub_active.join("appstream.xml"),
        "<components origin=\"flatpak\"></components>",
    )
    .unwrap();

    // Flatpak Fedora OCI layout (NO active/ symlink!)
    let oci_dir = fp_root.join("fedora/x86_64");
    let oci_icons = oci_dir.join("icons/64x64");
    fs::create_dir_all(&oci_icons).unwrap();
    {
        let mut enc = GzEncoder::new(
            fs::File::create(oci_dir.join("appstream.xml.gz")).unwrap(),
            Compression::fast(),
        );
        enc.write_all(b"<components origin=\"flatpak\"></components>")
            .unwrap();
        enc.finish().unwrap();
    }

    let rpm_sources =
        discover_rpm_catalogs_in(&[rpm_xml_dir], &[tmp.path().join("swcatalog/icons")], true);
    assert_eq!(rpm_sources.len(), 1);
    assert_eq!(rpm_sources[0].origin, "fedora");
    assert_eq!(rpm_sources[0].icon_dirs, vec![rpm_icon_128]);
    let fp = rpm_sources[0].fingerprint.as_ref().unwrap();
    assert_eq!(fp.blake3_hex.len(), 64);
    assert!(!quick_stat_changed(&rpm_sources[0].xml_path, fp.mtime_ns, fp.file_size).unwrap());

    let fp_sources = discover_flatpak_catalogs_in(&fp_root, InstallScope::System, "x86_64", true);
    assert_eq!(fp_sources.len(), 2);
    // Sorted by remote name: "fedora" then "flathub"
    assert_eq!(fp_sources[0].origin, "fedora");
    assert_eq!(fp_sources[0].source_id, "flatpak:system:fedora");
    assert!(
        fp_sources[0]
            .xml_path
            .ends_with("fedora/x86_64/appstream.xml.gz")
    );
    assert_eq!(fp_sources[0].icon_dirs, vec![oci_icons]);

    assert_eq!(fp_sources[1].origin, "flathub");
    assert_eq!(fp_sources[1].source_id, "flatpak:system:flathub");
    assert!(
        fp_sources[1]
            .xml_path
            .ends_with("flathub/x86_64/active/appstream.xml")
    );
    assert_eq!(fp_sources[1].icon_dirs, vec![flathub_icons]);

    let fp2 = fingerprint_file(&fp_sources[1].xml_path).unwrap();
    assert_eq!(fp2.blake3_hex.len(), 64);
}

#[test]
fn curated_data_assets_validate_cleanly() {
    let dir = data_dir();

    // 1. cli-overlay.json
    let cli_path = dir.join("cli-overlay.json");
    let entries = load_cli_overlay(&cli_path).unwrap();
    assert!(
        entries.len() >= 120,
        "expected >= 120 curated CLI tools, got {}",
        entries.len()
    );
    let mut seen_rpms = HashSet::new();
    for entry in &entries {
        assert!(
            seen_rpms.insert(entry.rpm.to_ascii_lowercase()),
            "duplicate rpm entry in cli-overlay.json: {}",
            entry.rpm
        );
        assert!(
            !entry.binaries.is_empty(),
            "empty binaries for {}",
            entry.rpm
        );
        assert!(
            (1..=3).contains(&entry.pop_tier),
            "pop_tier out of 1..=3 for {}",
            entry.rpm
        );
    }
    assert!(
        entries
            .iter()
            .any(|e| e.rpm == "ripgrep" && e.binaries.contains(&"rg".to_string()))
    );
    assert!(
        entries
            .iter()
            .any(|e| e.rpm == "fd-find" && e.binaries.contains(&"fd".to_string()))
    );
    assert!(entries.iter().any(|e| e.rpm == "bootc"));

    // Verify zstd compressed overlay + user TOML override merge
    let tmp = TempDir::new().unwrap();
    let zst_path = tmp.path().join("cli-overlay.json.zst");
    {
        let raw = fs::read(&cli_path).unwrap();
        let mut enc =
            zstd::stream::write::Encoder::new(fs::File::create(&zst_path).unwrap(), 3).unwrap();
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
    }
    let user_toml = tmp.path().join("cli-overlay.toml");
    fs::write(
        &user_toml,
        r#"
# Custom user override
[[tool]]
rpm = "ripgrep"
homebrew = "ripgrep"
name = "ripgrep (Custom)"
binaries = ["rg"]
categories = ["Search"]
tags = ["custom"]
summary = "User customized ripgrep summary"
pop_tier = 1

[[tool]]
rpm = "my-internal-cli"
name = "My Internal CLI"
binaries = ["mycli"]
summary = "Team internal developer tool"
example = "mycli status"
pop_tier = 2
"#,
    )
    .unwrap();

    let merged = load_cli_overlay_with_user_override(&zst_path, Some(&user_toml)).unwrap();
    assert_eq!(merged.len(), entries.len() + 1);
    let rg = merged.iter().find(|e| e.rpm == "ripgrep").unwrap();
    assert_eq!(rg.name, "ripgrep (Custom)");
    assert!(merged.iter().any(|e| e.rpm == "my-internal-cli"));

    // Direct TOML parser test
    let parsed_toml = parse_cli_overlay_toml(&fs::read_to_string(&user_toml).unwrap()).unwrap();
    assert_eq!(parsed_toml.len(), 2);

    // 2. id-equivalences.json
    let eq_map = load_id_equivalences(&dir.join("id-equivalences.json")).unwrap();
    assert!(eq_map.len() >= 20);
    let required_pairs = [
        ("org.mozilla.Firefox", "org.mozilla.firefox"),
        ("org.mozilla.Thunderbird", "org.mozilla.thunderbird"),
        ("net.thunderbird.Thunderbird", "org.mozilla.thunderbird"),
        ("org.videolan.vlc", "org.videolan.VLC"),
        ("org.gnome.Meld", "org.gnome.meld"),
        ("org.zealdocs.zeal", "org.zealdocs.Zeal"),
        ("org.prusa.PrusaSlicer", "com.prusa3d.PrusaSlicer"),
        ("io.github.NhekoReborn.Nheko", "im.nheko.Nheko"),
        ("com.github.phase1geo.minder", "io.github.phase1geo.minder"),
        ("net.wz2100.warzone2100", "net.wz2100.wz2100"),
    ];
    for (a, b) in required_pairs {
        assert!(
            eq_map.are_equivalent(a, b),
            "expected equivalence between {a} and {b}"
        );
        assert_eq!(eq_map.canonical_for(a), Some(b));
    }

    // 3. curated.d/*.yaml
    let curated_dir = dir.join("curated.d");
    let tabs = load_curated_tabs_dir(&curated_dir).unwrap();
    assert_eq!(tabs.len(), 6);
    let ids: Vec<&str> = tabs.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "featured",
            "fedora-picks",
            "creative",
            "dev-systems",
            "privacy",
            "ai-tools"
        ]
    );
    let ai_tab = tabs.iter().find(|t| t.id == "ai-tools").unwrap();
    let vendor_section = ai_tab
        .sections
        .iter()
        .find(|s| s.id == "vendor-ai")
        .unwrap();
    assert_eq!(
        vendor_section.vendor_apps,
        vec!["com.openai.ChatGPT", "com.google.Antigravity"]
    );

    // Ensure 100% Fedora Legal compliance (no non-free repo names anywhere in curated tabs)
    for file in fs::read_dir(&curated_dir).unwrap().flatten() {
        let content = fs::read_to_string(file.path())
            .unwrap()
            .to_ascii_lowercase();
        assert!(
            !content.contains("rpmfusion"),
            "non-free repo in {:?}",
            file.path()
        );
        assert!(
            !content.contains("negativo17"),
            "non-free repo in {:?}",
            file.path()
        );
        // Strict single-file loader also succeeds
        assert!(load_curated_tab_file(&file.path()).is_ok());
    }

    // Invalid YAML should fail validation
    assert!(parse_curated_tab_yaml("schema_version: 2\nid: bad\ntitle: Bad\n").is_err());
    assert!(
        parse_curated_tab_yaml(
            "schema_version: 1\nid: empty\ntitle: Empty\nsections:\n  - id: s1\n    title: S1\n    layout: bogus\n    apps: [a]\n"
        )
        .is_err()
    );
}

#[test]
fn live_fedora_45_full_corpus() {
    let fedora_rpm = Path::new("/usr/share/swcatalog/xml/fedora.xml.gz");
    let gnome_app_list = Path::new("/usr/share/swcatalog/xml/org.gnome.App-list.xml");
    let fedora_oci = Path::new("/var/lib/flatpak/appstream/fedora/x86_64/appstream.xml.gz");
    let flathub = Path::new("/var/lib/flatpak/appstream/flathub/x86_64/active/appstream.xml");

    if !fedora_rpm.is_file()
        || !gnome_app_list.is_file()
        || !fedora_oci.is_file()
        || !flathub.is_file()
    {
        eprintln!(
            "Skipping live Fedora 45 corpus test (one or more system AppStream files absent)"
        );
        return;
    }

    let locale = LocaleChain::from_locale("en_US.UTF-8");

    // 1. Live Discovery check
    let t_disc = Instant::now();
    let discovered = discover_all_catalogs(false);
    let disc_ms = t_disc.elapsed().as_secs_f64() * 1000.0;
    assert!(
        discovered.iter().any(|s| s.source_id == "rpm:fedora"),
        "expected rpm:fedora in discovered catalogs"
    );
    assert!(
        discovered
            .iter()
            .any(|s| s.source_id == "flatpak:system:flathub" && s.origin == "flathub"),
        "expected flatpak:system:flathub with origin='flathub'"
    );
    assert!(
        discovered
            .iter()
            .any(|s| s.source_id == "flatpak:system:fedora" && s.origin == "fedora"),
        "expected flatpak:system:fedora with origin='fedora'"
    );

    // 2. Fedora RPM catalog
    let t0 = Instant::now();
    let rpm_parsed = parse_catalog_file(
        fedora_rpm,
        &ParseOptions {
            origin: "fedora".into(),
            source_kind: SourceKind::Rpm,
            scope: InstallScope::System,
            locale: locale.clone(),
        },
    )
    .unwrap();
    let rpm_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        rpm_parsed.components.len() > 2500,
        "expected >2500 Fedora RPM components, got {}",
        rpm_parsed.components.len()
    );
    assert_eq!(rpm_parsed.skipped_malformed, 0);

    // 3. GNOME App-list merge catalog (301 merge="append" entries)
    let t1 = Instant::now();
    let merge_parsed = parse_catalog_file(
        gnome_app_list,
        &ParseOptions {
            origin: "org.gnome.App-list".into(),
            source_kind: SourceKind::Rpm,
            scope: InstallScope::System,
            locale: locale.clone(),
        },
    )
    .unwrap();
    let merge_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(merge_parsed.components.len(), 0);
    assert!(
        merge_parsed.merges.len() >= 300,
        "expected >=300 merge entries in org.gnome.App-list.xml, got {}",
        merge_parsed.merges.len()
    );
    assert_eq!(merge_parsed.skipped_malformed, 0);

    // 4. Fedora OCI Flatpak catalog (NO active/ symlink)
    let t2 = Instant::now();
    let oci_parsed = parse_catalog_file(
        fedora_oci,
        &ParseOptions {
            origin: "fedora".into(),
            source_kind: SourceKind::Flatpak,
            scope: InstallScope::System,
            locale: locale.clone(),
        },
    )
    .unwrap();
    let oci_ms = t2.elapsed().as_secs_f64() * 1000.0;
    assert!(
        oci_parsed.components.len() > 500,
        "expected >500 Fedora OCI components, got {}",
        oci_parsed.components.len()
    );
    assert!(oci_parsed.components.iter().all(|c| c.origin == "fedora"));
    assert_eq!(oci_parsed.skipped_malformed, 0);

    // 5. Flathub catalog (~54 MiB uncompressed)
    let t3 = Instant::now();
    let mut flathub_parsed = parse_catalog_file(
        flathub,
        &ParseOptions {
            origin: "flathub".into(),
            source_kind: SourceKind::Flatpak,
            scope: InstallScope::System,
            locale: locale.clone(),
        },
    )
    .unwrap();
    let flathub_ms = t3.elapsed().as_secs_f64() * 1000.0;
    assert!(
        flathub_parsed.components.len() > 4800,
        "expected >4800 Flathub components, got {}",
        flathub_parsed.components.len()
    );
    assert!(
        flathub_parsed
            .components
            .iter()
            .all(|c| c.origin == "flathub")
    );
    assert_eq!(flathub_parsed.skipped_malformed, 0);

    // Verify org.gimp.GIMP resolves English (NOT Arabic!)
    let gimp = flathub_parsed
        .components
        .iter()
        .find(|c| c.id == "org.gimp.GIMP")
        .expect("org.gimp.GIMP must exist in live Flathub catalog");
    assert_eq!(gimp.name, "GNU Image Manipulation Program");
    assert_eq!(gimp.name_en, "GNU Image Manipulation Program");
    assert!(gimp.is_flathub_verified());

    // Verify org.mozilla.firefox preserves Flathub verification, direct_upload, manifest, build_log_url, & entity unescaping
    let firefox = flathub_parsed
        .components
        .iter()
        .find(|c| c.id == "org.mozilla.firefox")
        .expect("org.mozilla.firefox must exist in live Flathub catalog");
    assert!(firefox.is_flathub_verified());
    assert!(firefox.flathub_direct_upload());
    assert!(firefox.flathub_manifest().is_some());
    assert!(firefox.flathub_build_log_url().is_some());
    assert!(
        firefox.summary.contains('&') && !firefox.summary.contains("&amp;"),
        "expected unescaped '&' in Firefox summary, got: {}",
        firefox.summary
    );

    // 6. Apply 2-pass org.gnome.App-list.xml merges onto Flathub without creating phantoms
    let before_len = flathub_parsed.components.len();
    let t4 = Instant::now();
    let merge_stats = apply_merges(&mut flathub_parsed.components, &merge_parsed.merges);
    let apply_ms = t4.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(flathub_parsed.components.len(), before_len);
    assert!(
        merge_stats.appended > 100,
        "expected >100 GNOME featured apps matched on Flathub, got {:?}",
        merge_stats
    );

    let total_components =
        rpm_parsed.components.len() + oci_parsed.components.len() + flathub_parsed.components.len();
    let total_ms = rpm_ms + merge_ms + oci_ms + flathub_ms + apply_ms;

    eprintln!(
        "\n=== LIVE FEDORA 45 APPSTREAM CORPUS BENCHMARK ===\n\
         Discovery:       {disc_ms:.2} ms ({} sources)\n\
         fedora.xml.gz:   {rpm_ms:.2} ms ({} components)\n\
         App-list.xml:    {merge_ms:.2} ms ({} merge overlays)\n\
         fedora OCI .gz:  {oci_ms:.2} ms ({} components)\n\
         flathub .xml:    {flathub_ms:.2} ms ({} components)\n\
         2-pass merge:    {apply_ms:.2} ms (appended={}, unmatched={})\n\
         TOTAL:           {total_ms:.2} ms ({total_components} components, 0 malformed)\n",
        discovered.len(),
        rpm_parsed.components.len(),
        merge_parsed.merges.len(),
        oci_parsed.components.len(),
        flathub_parsed.components.len(),
        merge_stats.appended,
        merge_stats.unmatched,
    );
}
