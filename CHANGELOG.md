# Changelog

All notable user-facing changes to **Boreal** are documented in this file.

## [0.2.0] — 2026-12-22

### Added
- **Bento Categories Showcase:** Added a dedicated **Categories** tab inside Explore with 11 organized buckets (`Games`, `Development`, `Graphics & Photography`, `Audio & Video`, `Office & Productivity`, `Internet & Network`, `System & Utilities`, `Science`, `Education`, `Fonts`, and `Add-ons & Extensions`).
- **Custom Dark & Light Vector Artwork:** Added 22 bespoke two-tone SVG category illustrations plus custom symbolic icons across preferences, trust pillars, updates, sideload, diagnostics, and fix-it views.
- **Category Drill-Down Controls:** Added a redesigned category header banner with an **All Categories** back button, exact item counts, and live sorting (`Popular`, `Name A–Z`, `Installed First`).
- **Expanded Preferences:** Exposed startup Explore tab selection (`Open Explore On`), optional startup catalog sync (`Sync Catalog on Start`), library inclusion toggle (`Include Libraries in Search`), actionable Two-Lane update shortcuts, staged offline update cancellation, and one-click disk cache cleanup.
- **Native Sudo Askpass Bridge:** Added native GUI authentication prompting support for privileged system workflows alongside Polkit helper actions.

### Fixed
- **Modal Dialog Backdrop Contrast:** Scoped canvas background styling to top-level windows so `Preferences`, `About`, and modal dialogs render legible Frosted Espresso and Warm Paper surfaces cleanly.
- **Search Relevance & Noise Filtering:** Added a query relevance floor, length-scaled similarity thresholds, gated fuzzy matching, and conditional trigram rescue so unrelated substring matches no longer flood results.
- **Category Count Parity & Ranking:** Aligned `app_matches_category` and `recall_browse` with bucket counting so card totals match drill-down results, while penalizing multi-category spam tags and secondary emulator tags in favor of primary-genre apps.
- **Icon Loading & Label Safety:** Added immediate desktop theme icon lookups, faster chunked icon swaps (`ICON_SWAP_CHUNK_SIZE = 12`), category-backfilled home cache rows, clean Pango text escaping, unique `NavigationView` tags, and non-truncating status pills in Storage Doctor.

### Packaging & Metadata
- Bumped workspace crates, RPM spec (`packaging/boreal.spec`), AppStream MetaInfo (`dev.boreal.Store.metainfo.xml`), KRunner metadata, and optional `boreal-qt` CMake project to `0.2.0`.
- Updated repository, issue tracker, systemd `Documentation=`, and Polkit URLs to `https://github.com/Jrixalo/boreal`.

---

## [0.1.0] — 2026-12-22

### Added
- Initial Fedora 45 release featuring the unvendored 8-crate Rust workspace, SQLite 3.54 FTS5 hybrid search, streaming zero-DOM AppStream parser, DNF5/Flatpak/AppImage/fwupd/`bootc` backends, 5-tab App Lifecycle Cockpit (permissions, Btrfs/zstd snapshots, rollbacks, source migration), Two-Lane Updates, Workstation Blueprints, zero-GTK CLI/`ratatui` TUI, exit-on-idle daemons, SELinux targeted policy, and GTK4/Libadwaita + optional Qt6/Kirigami frontends.
