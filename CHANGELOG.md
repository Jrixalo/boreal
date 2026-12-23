<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Changelog

All notable user-facing changes to **Boreal** are documented in this file.

## [Unreleased]

---

## [0.3.7] — 2026-12-23

### Added
- **GitHub Repository Sources:** Add GitHub repositories by `owner/repo`, `github.com/owner/repo`, or GitHub URL (including `.git` and repository sub-pages) as sources in Preferences → Sources or via `boreal github add|list|remove|enable|disable`. Inputs are validated, deduplicated case-insensitively, persisted locally in `~/.config/boreal/github-repos.json`, and can be enabled, disabled, opened on GitHub (with destination confirmation) or removed.
- **130 Bundled Curated GitHub Sources:** Fresh profiles receive a curated list of 130 verified, active GitHub repositories across Developer Tools, Media & Graphics, AI & Local Models, Security & Privacy, Backup & Sync, System & Networking, and Productivity & Office (`data/github-sources.json`). Each source displays its category, can be toggled or removed like a user-added source, and changes persist to `github-repos.json`. Adding, listing, toggling and removing sources makes no network request.

---

## [0.3.6] — 2026-12-23

### Added
- **Legal & Privacy Centre:** Native GTK4/Libadwaita centre (Settings → Legal & Privacy, application menu, About Boreal, first-launch welcome) with Overview, Privacy Policy, Terms of Use, Software Licence (official GPL-3.0-or-later text), Third-Party Licence Explorer, Warranty & Disclaimers, Copyright & Trademarks, Security & Reporting, Data Management and Diagnostics & Export. Supports in-document search, copy text, source-document links, document version/last-updated metadata, keyboard navigation, selectable text and light/dark JX themes with no WebKit or remote pages.
- **Third-Party Licence Explorer:** Fully offline, searchable, filterable (SPDX licence expression, direct/transitive/system) and keyboard-navigable explorer generated reproducibly from `Cargo.lock` via `cargo metadata` and `THIRD-PARTY-NOTICES.md`; shows name, exact version, SPDX/compound expression, bundled licence text, copyright notices, direct/transitive/system and bundled/system status, verified HTTPS upstream/source links and MPL source-availability notes. Identical licence texts are deduplicated by content identifier without removing attribution.
- **First-Launch Welcome:** Lightweight professional welcome screen with exact privacy/licence/legal-notice links and a single "Get Started" action; no compulsory agreement checkbox, no forced GPL acceptance, no marketing consent, no account and no network activity. Acknowledged once per profile in `~/.config/boreal/ui-settings.json`; existing profiles are treated as already welcomed so upgrades do not repeatedly interrupt users. Can be replayed from Data Management.
- **Data Management:** Live local storage usage (total, catalogue DB, icon cache, screenshot cache, download cache, transaction history/state DB, snapshots, config/data/cache totals, diagnostic logs), storage locations with Open Folder actions, and confirmed safe controls: clear icon/screenshot media cache, clear download cache, clear finished transaction history (active, staged-reboot and recovery entries preserved), reset preferences, restore first-launch welcome. Cleanup stays inside Boreal-managed directories, never follows symlinks, refuses while operations are active, respects database locks, and never deletes installed apps, user app data, personal docs, snapshots, rollback info, credentials, active downloads or recovery journals.
- **Privacy-Hardened Diagnostics:** New `boreal_core::privacy::sanitize_diagnostics` redacts usernames/home paths, hostnames, IP/MAC addresses, serials/device IDs, tokens, API keys, cookies, credentials, sensitive env values, private repo URLs and sensitive URL query params. About debug info and Diagnostics & Export show a sanitised preview by default with Copy/Save; nothing is uploaded automatically and raw unsanitised reports are never exposed. Includes synthetic sensitive-data regression tests.
- **Contextual Safety Notices:** Severity-appropriate inline notices for unverified applications, sideloaded packages, third-party repositories, privileged operations, firmware updates, application migration, destructive uninstallation, diagnostic export and external websites (which now name the exact destination before opening). Notices never claim a verified publisher guarantees safety and are not permanently dismissible.
- **Privacy & Legal Documentation:** `docs/DATA-FLOW-AUDIT.md` (source-level audit of 22 data flows, local storage/retention, external providers, telemetry/cookie findings), `PRIVACY.md`, `TERMS.md` (informational notice that does not restrict GPL-3.0-or-later rights), `DISCLAIMER.md` (GPL warranty terms, operational risks and preserved statutory rights including the Australian Consumer Law), with consistent version/last-updated metadata.
- **Offline CLI Legal Commands:** `boreal legal [overview|privacy|terms|disclaimer|trademarks|license|security]`, `boreal legal --list`, `boreal license`, `boreal licenses [--search] [--license] [--kind] [--show]` and `boreal privacy [status]`, with JSON/YAML structured output, correct exit codes (unknown topic/kind = 2), broken-pipe handling, zero GTK dependency and no daemon startup.

### Changed
- **IP and License Hygiene:** Consistent SPDX copyright/license headers across first-party files, accurate copyright notices, TRADEMARK.md, CONTRIBUTING.md (DCO 1.1), THIRD-PARTY-NOTICES.md, SECURITY.md, automated SPDX/dependency compliance checks, deterministic release provenance/integrity checks, and the documented runtime boundary for future independent proprietary components. GPL-3.0-or-later licensing and Fedora/COPR eligibility are unchanged.
- **About Boreal:** Shows copyright, Legal & Privacy / Privacy Policy / Third-Party Licences links, release highlights and sanitised diagnostics; external links confirm the destination before opening.

---

## [0.3.5] — 2026-12-23

### Fixed
- **Migrate Validation:** `boreal migrate` now rejects uninstalled apps, `--from` mismatches, unknown `--to` remotes, and same-remote no-ops before planning instead of fabricating a `fedora` source remote (#29).
- **Running-App Detection:** `boreal migrate` determines `app_is_running` from live `flatpak ps` instances instead of stale `/run/user/<uid>/.flatpak/<id>` directories (#30).
- **Undo & History IDs:** `boreal undo` accepts IDs printed by `boreal history`; numeric DNF5 IDs plan undo, while Boreal journal IDs (`gui-*`) get a clear explanation, and `history` prints full copyable IDs (#28).
- **Storage Accounting:** `boreal storage` measures Boreal Catalog DB Cache from catalog database files and reports `~/.cache/boreal/downloads` separately as removable (#31).
- **Broken Pipe Handling:** The CLI restores default `SIGPIPE` handling, so piping to `head`/`less` exits cleanly (141) instead of panicking with exit 101 (#32).
- **Unknown Install Targets:** `boreal install` without `--source` now errors for IDs not in the catalog instead of printing a Flatpak preview plan (#33).
- **Host-Aware GUI Chrome:** Non-Fedora hosts show neutral status bar sources (`Flatpak`), tooltips, search label, Featured heading (`Picked for You`), `--help` about text, and hide the Fedora Picks curated tab (#34).

---

## [0.3.4] — 2026-12-23

### Fixed
- **Flatpak Metadata Permissions:** Sync now parses cached remote OSTree summary metadata (`xa.data`) and stores real base permissions for all Flatpak apps, not just installed refs; installed refs still layer user overrides (#15).
- **Wayland Filter & Display Pillar:** `search --wayland` now matches uninstalled Flathub apps from their real manifest sockets instead of only the three installed apps, and the Display pillar reports Wayland fit honestly (#16).
- **Unknown Confinement Honesty:** Apps without permission metadata are reported as `Unknown` instead of falsely claiming `Strict Sandbox` / "no static sandbox holes" (#15).
- **Real Binary Paths Only:** Catalog binary rows now include only paths that actually exist on the host (or real Flatpak deployment/export paths); fabricated `/usr/bin/...` and Homebrew paths are gone, so `bin:` search only matches real binaries (#14).
- **Homebrew Candidate Gating:** Phantom Homebrew source candidates are only created when Homebrew is actually installed, never merely because the host is Atomic or non-Fedora (#12).
- **Host-installed Overlay Detection:** The daemon sync path checks `/usr/bin` for CLI-overlay binaries, so host-installed tools (pacman/apt/etc.) are marked installed and appear in `search --installed` (#20).
- **Catalog Engine Version:** Sync stores the Boreal engine version in catalog metadata and preflight invalidates catalogs built by a previous version, automatically rebuilding after upgrades (#17).
- **Overlay License Fallback:** CLI-overlay entries persist the FOSS license fallback used by trust assessment instead of leaving `license_spdx` NULL; `boreal trust` no longer labels FOSS tools as "Proprietary / Unknown" (#25).
- **Blueprint Export Filtering & Permissions:** Blueprint export excludes Flatpak runtimes/addons/libraries and duplicate Flatpak console apps from `cli_tools`, hardcodes `homebrew` only when genuinely installed, and exports real effective permissions without requiring a user override; export → diff roundtrips converge (#21, #22).
- **Install Source & Local File Validation:** `boreal install --source` now errors with available sources when the requested source does not match instead of silently choosing another; local file paths are rejected with a `boreal sideload` hint instead of being passed to Flatpak (#13, #19).
- **Safe Remove, Perms & Snapshot Checks:** `boreal remove` errors for non-installed or host-managed apps instead of falling into dnf5; `perms set/reset` and `snapshot create` validate the Flatpak app is installed even on `--dry-run` (#24, #23).
- **Sideload RPM Honesty:** Missing/failing `rpm` inspection emits explicit warnings instead of silently returning empty details; `--integrate` with an RPM fails clearly as unsupported (#26).
- **Fix-It Host Gating:** Non-Fedora hosts hide Fedora-only DNF5/COPR/media-codec recovery workflows and never display `dnf5`/`fedora-third-party` commands (#18).

---

## [0.3.3] — 2026-12-23

### Fixed
- **User-install Sync Lookup:** `boreal-gui` now locates `boreal-sync` in the `$PREFIX/libexec/boreal/` layout, and the user installers add/remove a `$PREFIX/bin/boreal-sync` symlink (#1).
- **Non-Fedora Host Detection:** `HostProbe` now rejects non-Fedora hosts instead of guessing `MutableFedora`; `boreal doctor` reports `unsupported` with a clear warning, and CLI/TUI/GUI/daemon paths no longer route non-Fedora systems into RPM or Atomic workflows (#2).
- **Actionable RPM Backend Errors:** dnf5 operations and `sudo dnf5` fallbacks now fail with a clear `RPM backend unavailable` message when dnf5daemon/dnf5 is missing instead of raw D-Bus or spawn errors (#3).
- **Browse Filters:** `search --source` and anti-feature browse filters now apply before SQL `LIMIT`, and strict-sandbox/Wayland browse scans the full matching set so result pages are no longer nearly empty (#5).
- **Curated CLI Overlay Provenance:** Overlay-only CLI entries now use the distinct `cli-overlay` origin with unverified curated provenance instead of claiming Fedora Koji/GPG verification; only genuine official Fedora RPMs keep Fedora verification (#11).
- **Source Label Filters:** `search --source` now accepts the labels shown in the SOURCES column (`flathub`, `fedora-oci`, `flatpak`, `fedora-rpm`, `3p-rpm`, `brew`, `distrobox`, `appimage`) plus `rpm`, with case/space/underscore normalization, while keeping raw package origins (`fedora`, `updates`, `extra`, `cli-overlay`, etc.) (#6).
- **Consistent Installed Counts:** `CatalogStats.installed_apps_count` now counts installed apps and addons while excluding `runtime` and `library` rows, matching `boreal search --installed` and the GUI Installed view; `--include-libraries` remains the explicit expansion (#9).
- **Pin Resolves Installed Version:** `boreal pin <id>` without an explicit `[VERSION]` now stores the actual installed EVR or Flatpak commit (and errors clearly when the app is not installed) instead of persisting the literal `"installed"` placeholder (#7).
- **Accurate Sibling Sync Count:** `boreal sync` now reports the real installed Flatpak count when delegating to the sibling `boreal-sync` binary, and the standalone `boreal-sync` summary includes the Flatpak app/runtime counts (#8).
- **Deduped Binary Listing:** `boreal info` (plus TUI, GUI detail, and daemon detail API via `get_binaries_for_app`) now lists each unique `(bin_name, full_path)` once when an app has multiple merged package rows (#10).
- **Non-Fedora Support Docs:** README and User Guide now document what works on non-Fedora Linux (Flatpak, fwupd, AppImage, CLI, optional DevTools) versus Fedora-only features (RPM/dnf5, Atomic OS, SELinux helper), matching `boreal doctor`'s `Unsupported (non-Fedora host)` report (#4).

---

## [0.3.2] — 2026-12-22

### Added
- **Custom Vendor Icons:** Added flat full-color vector icons for **ChatGPT** (green squircle + white knot) and **Google Antigravity** (blue squircle + white A + yellow dot). They appear on AI Tools cards, search results, and vendor download dialogs.
- **Fresh Screenshots & Docs:** Refreshed the AI Tools hub and vendor dialog screenshots, README, User Guide, AppStream metadata, and release installer tag for v0.3.2.

---

## [0.3.1] — 2026-12-22

### Fixed
- **Top Bar Alignment:** Sidebar and content header bars now render at the exact same height with a continuous bottom border.
- **Sidebar Seam:** Removed the stray 1px vertical divider between the left navigation sidebar and the main window.
- **Panel Color Mismatch:** Header bar, sidebar, status bar, and main canvas now use the same flat `@jx_canvas` color; no more mixed charcoal/transparent surfaces.

### Changed
- **Flat JX Design System Styling:** Removed the window glow gradients, header sheen gradient, hero/category gradients, card hover shadows, and toast elevation shadows. Panels, cards, buttons, inputs, badges, borders, and radii now follow the flat Jrixalo Design System JX tokens and foundations (`6/9/16/999` radii, `@jx_border` hairlines, tonal badge mixes).
- **Theme Naming:** Preferences and About now label the palettes **JX Dark (Coral & Cream)** and **JX Light (Warm Paper)** to match the design system.
- **Docs & Screenshots:** Refreshed README, User Guide, CHANGELOG, all README screenshots, and the release installer default tag for v0.3.1.

---

## [0.3.0] — 2026-12-22

### Added
- **AI Tools Hub:** New curated **AI Tools** Explore tab featuring local AI chat assistants and coding agents from Flathub (`Jan`, `LM Studio`, `Alpaca`, `GPT4All`, `ChatQT`, `KAIChat`, `Reins`, `Moose`, `OpenCode`).
- **Official Vendor Apps:** Curated official download cards for **ChatGPT** (OpenAI) and **Google Antigravity** (Google) with clear vendor/proprietary labeling. ChatGPT downloads OpenAI's official Fedora RPM and opens Boreal's verified Sideload Inspector; Antigravity opens Google's official downloads or copies the official CLI command.
- **AI CLI Tools:** Added curated CLI entries for `ollama`, `goose`, `llm`, `llama.cpp`, and `ramalama` with friendly summaries and examples.
- **Vendor Search Suggestions:** Typing `chatgpt`, `openai`, `codex`, `antigravity`, or `google` in the store search shows official vendor cards alongside catalog results.
- **Easy Release Installation:** Added a one-command user installer (`install.sh`) that verifies the release SHA-256 checksum and installs Boreal into `~/.local` without root, plus downloadable prebuilt Linux bundles, Fedora 45 RPMs/SRPM, and SHA-256 checksums on every GitHub release.
- **One-Click ChatGPT Install:** The ChatGPT vendor dialog downloads the official OpenAI RPM with live progress and opens Boreal's existing verified Sideload Inspector for signature/script review and Polkit-approved installation.

### Changed
- Added shared `data/vendor-apps.json` manifest installed by RPM, user install, and `bootc` container images.
- Added `vendor_apps` support to the curated storefront YAML schema and custom sparkles icon for the AI tab.
- Added `scripts/build-release-assets.sh` and updated README/User Guide install instructions for release bundles and RPMs.
- Added an optional `--with crates_io` RPM spec mode for convenience release builds while keeping the default Fedora unvendored system-crate build path.

### Fixed
- Desktop **Updates** and **Installed** launcher actions now route correctly through `boreal://updates` and `boreal://installed`.
- User-scoped installs now discover `curated.d/` and `cli-overlay.json` from `~/.local/share/boreal` (with an embedded CLI overlay fallback).

---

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
