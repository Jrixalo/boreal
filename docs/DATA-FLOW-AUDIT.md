<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Boreal Privacy and Data-Flow Audit

**Audit version:** 1.0
**Last updated:** 2026-12-23
**Scope:** workspace crates, executables, helper, daemon, plugin and installation
scripts at Boreal 0.3.7.

This audit records actual data flows found in the source tree. It distinguishes
Boreal-controlled behaviour from independent third-party services and system
package managers. It does not claim that Boreal performs no external network
requests; several features necessarily contact repositories, media servers and
vendor endpoints. Source references use the current repository paths and
function names; line numbers may move as code evolves.

## Summary of verified findings

- No analytics, advertising, telemetry or crash-reporting SDK or upload
  endpoint is present in the source tree at this revision.
- No account system, subscription, cookie store or persistent search history
  is present. Boreal requires no licence click-through to run.
- Boreal stores catalogue, transaction, media-cache, snapshot, download and
  configuration data locally under XDG paths (see [Local storage](#local-storage-and-retention)).
- External network activity occurs directly for media downloads (icons and
  screenshots), official vendor package downloads, remote blueprint fetches,
  installation downloads from GitHub Releases, and through system package
  managers/tools (Flatpak, dnf5daemon/DNF5, fwupd, Linux firmware/network
  services) when invoked.
- Diagnostic export (About dialog and Legal & Privacy preview) now uses
  sanitised output by default (`crates/boreal-core/src/privacy.rs`).
- GitHub repository sources (`crates/boreal-core/src/github_sources.rs`) are
  parsed, deduplicated and stored locally in `~/.config/boreal/github-repos.json`
  by the GUI Sources page and `boreal github` commands. Fresh profiles start from
  the bundled curated list embedded from `data/github-sources.json` (130 active
  repositories verified at build time); the list is written to the config file
  on the first add, remove or toggle. Adding, listing, toggling and removing
  sources makes no network request; the only external action is opening the
  repository URL in the default browser after the destination-confirmation
  dialog.
- The Legal & Privacy centre, first-launch welcome screen, embedded legal
  documents, offline Third-Party Licence Explorer (`data/third-party-licenses.json`,
  `crates/boreal-core/src/third_party.rs`), and CLI commands `boreal legal`,
  `boreal license`, `boreal licenses`, `boreal privacy` and `boreal privacy
  status` perform **no network requests** and start no daemon. External links
  confirm their exact destination before opening the default browser.
  Data Management cleanup is confined to Boreal-managed cache/journal paths
  with explicit confirmation (`crates/boreal-core/src/data_management.rs`,
  `crates/boreal-gui/src/views/legal.rs`).

## Detailed data flows

| # | Data category | Originating component | Purpose | Destination | Local or external | Trigger | Automatic or user-initiated | Storage location | Retention behaviour | User controls | Source / implementation reference |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Catalogue metadata, package/application inventory, permissions, filesystem stats | `boreald` / `boreal-sync` / built-in CLI sync | Build local search catalogue and trust/wayland/update metadata | Local SQLite catalogue; reads `/etc/os-release`, AppStream caches, Flatpak trees/config, rpmdb, `/var/cache/libdnf5`, installed binaries | Local (reads local files and D-Bus) | `boreal sync`, GUI Sync, `boreal-sync.timer` if enabled | User-initiated or explicitly enabled timer | `~/.cache/boreal/catalog.*.db`, `catalog.current`; state in `~/.local/state/boreal/state.db` | Generation-swapped; old generations garbage-collected; persists until removed/sync | Manual sync; `--local-only`/`--skip-rpm`; disable timer | `crates/boreald/src/sync.rs` (`run_sync_internal`, `is_catalog_unchanged`, `fetch_live_rpm_stage_b`), `crates/boreal-cli/src/sync.rs` (`run_builtin_sync`), `crates/boreal-appstream/src/discovery.rs` |
| 2 | Remote package metadata and advisories | dnf5daemon session via system D-Bus (used by sync/update/install) | List available/installed RPMs, upgrades, comps, advisories; DNF5 may refresh repo metadata | Configured DNF5 repositories (Fedora mirrors, third-party repos) through `dnf5daemon-server` | External (via independent dnf5daemon/libdnf5) | Sync, update check, package operations | User-initiated sync/operation (dnf5daemon may refresh metadata according to its config) | `/var/cache/libdnf5`, rpmdb, local catalog | Managed by dnf5 | Configure/remove repositories; disable sync | `crates/boreal-backends/src/dnf5.rs` (`DnfSession`, `list_available_and_installed_stream`, `plan_goal`), `crates/boreald/src/sync.rs` (`fetch_live_rpm_stage_b`) |
| 3 | Flatpak remote metadata, app/runtime downloads, updates | Flatpak CLI backend and Flatpak daemon/system files | List installed/remote refs, updates, install/update/uninstall/migrate Flatpak apps; flatpak commands contact configured remotes | Configured Flatpak remotes (e.g. `flathub`, Fedora OCI remotes, custom remotes) | External when invoking Flatpak operations that contact remotes; local reads otherwise | Sync/update check/install/remove/migrate/rollback | User-initiated operations; sync reads cached/local state (and optional update listing) | `/var/lib/flatpak`, `~/.local/share/flatpak`, Flatpak cache | Managed by Flatpak | Configure remotes in Software Sources; opt-in operations | `crates/boreal-backends/src/flatpak.rs` (`list_remotes_sync`, `list_cached_updates_sync`, `list_updates`, `install`, `update`, `uninstall`, `execute_migration`, `run_flatpak`), `crates/boreald/src/sync.rs` (`collect_cached_flatpak_permissions`) |
| 4 | Firmware/device metadata and firmware updates | fwupd backend over system D-Bus (`org.freedesktop.fwupd`), UPower for battery gate | List devices/upgrades/history; install firmware via fwupd; check AC/battery/TPM2/LUKS preflight | Local fwupd daemon; fwupd may contact LVFS/metadata servers according to system configuration | Local D-Bus; external via independent fwupd service | Updates view/check, firmware update action | User-initiated (updates view may probe daemon when opened) | fwupd local state; Boreal does not store firmware data beyond history display | Managed by fwupd | Do not initiate firmware update; system fwupd config | `crates/boreal-backends/src/fwupd.rs` (`FwupdBackend::get_devices`, `get_upgrades`, `install_with_fd`, `detect_tpm2_luks_host`, `query_upower_on_battery`) |
| 5 | Icon and screenshot media URLs and HTTP metadata | `boreal-media` HTTP/2 client used by GUI Explore/Detail/Updates and sync icon precache | Download remote app icons/screenshots into bounded local cache | URLs from AppStream/catalogue (e.g. Flathub, Fedora or upstream metadata hosts) | External HTTPS (request URL, headers, IP) | Opening views, decoding deferred icons, online sync precache; metered/offline gates | Automatic on view when cached asset missing and network permitted; sync precache when online/unmetered | `~/.cache/boreal/media/` WebP files + `state.db::media_cache` LRU index | 256 MiB bounded LRU; `--local-only`/offline/metered skips; clearable | Clear media cache; metered policy; local/offline sync; no cookie jar | `crates/boreal-media/src/pipeline.rs` (`MediaPipeline::new`, `fetch_remote`, `precache_home_icons`, `BOREAL_USER_AGENT = "Boreal/0.1 (Fedora)"`), `crates/boreal-media/src/cache.rs` (`DiskMediaCache`) |
| 6 | Official vendor package download | GUI vendor app dialog (`views/vendor_apps.rs`) | Download official vendor RPM to local cache so user can inspect/sideload | Vendor URL from bundled `data/vendor-apps.json` (currently official OpenAI/ChatGPT and Google/Antigravity download URLs) | External HTTPS; user agent `Boreal/<version> (Fedora)`, no cookies/auth | User presses "Download & Install" in vendor dialog | User-initiated | `~/.cache/boreal/downloads/<filename>.part` then final `.rpm` | Cached until manually removed, data-management clear, or system cleanup | Clear download cache; do not press download; inspect/download page via browser | `crates/boreal-gui/src/views/vendor_apps.rs` (`download_and_install_rpm`, `download_to_file`, `parse_vendor_apps`), `data/vendor-apps.json` |
| 7 | Remote blueprint fetch | CLI blueprint apply/diff (`blueprint_apply.rs`) | Retrieve user-supplied remote blueprint YAML | User-specified HTTPS URL or `boreal://blueprint/...` resolved to HTTPS; fetched using system `curl` | External HTTPS (user-specified host) | User runs `boreal blueprint apply/diff` with remote URI | User-initiated | Blueprint temp/data in memory; applied changes stored in Boreal state/config | Not persisted as a remote copy except resulting applied state | Refuse remote URI/use local file; http:// blocked | `crates/boreal-cli/src/blueprint_apply.rs` (`classify_blueprint_source`, remote fetch around `curl` invocation), `crates/boreal-core/src/blueprint.rs` |
| 8 | GitHub release downloads and update tag check | `install.sh` installer; optional user-run installation | Download release bundle, install.sh helper, and `SHA256SUMS`; resolve latest release tag | `https://github.com/Jrixalo/boreal/releases/...` and `https://api.github.com/repos/Jrixalo/boreal/releases/latest` via `curl`/`wget` | External HTTPS (request metadata/IP to GitHub) | User runs `install.sh` | User-initiated | `~/.local/` installed files; temporary archive/checksum files in temp dir | Temp files removed by installer; installed files persist | Inspect script; pass `--bundle`/`--version`; use distro package | `install.sh` (`fetch_url`, GitHub API lookup, `BASE_URL`, `SHA256SUMS`), `scripts/build-release-assets.sh` |
| 9 | Application catalogue and media cache contents | `boreal` CLI / `boreal-gui` / sync | Local search, browsing, trust and permission display | Local SQLite FTS5 catalogue DB and state DB; local files | Local only (no telemetry upload) | Any search/browse/detail command/UI | User-initiated view/command; sync builds it | `~/.cache/boreal/catalog.current` (generation DBs), `~/.local/state/boreal/state.db` | Generation-swapped and GC'd; state DB persists | `boreal clean --cache`/`storage`, delete cache/state directories, Data Management | `crates/boreal-core/src/db.rs` (`CatalogDb`, `StateDb`), `crates/boreal-core/src/paths.rs`, `crates/boreal-cli/src/commands.rs` (`cmd_storage`, `cmd_clean`) |
| 10 | Search queries, filters and browse preferences | CLI search / GUI Explore/search | Local FTS/fuzzy search and filter state | Local process memory/SQLite query only | Local | User searches/browses | User-initiated | No persistent search history; only `ui-settings.json` default tab/library-search bool | Memory/process lifetime; preferences persist | No search history stored; reset preferences | `crates/boreal-core/src/search.rs`, `crates/boreal-gui/src/state.rs` (`SearchDebounceState`), `crates/boreal-gui/src/state.rs` (`UiSettings`) |
| 11 | Installed software inventory and provenance/trust metadata | Catalogue builder, CLI/GUI commands | Show installed apps, package counts, trust tiers, permissions, updates, storage audit | Local CPU/memory/DB; displayed to user | Local | Status/search/info/trust/storage/sync | User-initiated or sync | `catalog.current` database; `state.db` pins/masks/history | Persist until sync/clean/removal | Sync/clean/remove state; no external upload | `crates/boreald/src/sync.rs`, `crates/boreal-core/src/trust.rs`, `crates/boreal-core/src/db.rs` |
| 12 | Operating system, desktop, hardware and boot layout probes | `HostProbe`, `HostMode` detect, layout probe, firmware gate | Determine host mode, Fedora eligibility, snapshot support, desktop/Wayland, battery/TPM2/LUKS preflight | Local `/etc/os-release`, `/etc/fedora-release`, `/proc/self/mountinfo`, `/dev/tpm*`, `/etc/crypttab`, `/sys/class/block`, environment variables, D-Bus service probes | Local | GUI startup, CLI doctor/status, sync, updates/firmware views | Automatic on relevant command/view | Not persisted as a profile snapshot except values included in sanitised diagnostics | Transient; host mode stored in catalog meta and status display | Run commands offline; no external upload; diagnostic redaction | `crates/boreal-backends/src/host.rs` (`HostProbe::detect`, `detect_host_mode_offline`), `crates/boreal-backends/src/fwupd.rs` (`detect_tpm2_luks_host`), `crates/boreal-core/src/layout.rs` |
| 13 | Transaction/audit history | `StateDb` via GUI transactions / daemon; CLI history/undo | Record Boreal transaction journal (`tx_journal`, `tx_steps`) for history, recovery and undo guidance | Local SQLite state DB | Local | GUI install/update/remove/migrate transactions; CLI state writes | User-initiated operations; daemon recovery on startup | `~/.local/state/boreal/state.db` (`tx_journal`, `tx_steps`, pins, masks, boot coordination) | Persists until terminal-history clear/data deletion; active entries preserved | Data Management clear terminal history; `boreal history`/`undo`; delete state DB | `crates/boreal-core/src/db.rs` (`StateDb::enqueue_tx`, `list_transactions`, recovery functions), `crates/boreald/src/executor.rs`, `crates/boreal-gui/src/views/tx_dialog.rs` |
| 14 | Application snapshots and restore/manifest data | Flatpak backend snapshot/restore/migration; AppImage integration | Create/restore CoW/tar.zst snapshots of `~/.var/app/<id>` and overrides; migration backups | Local data directory | Local | User-initiated snapshot/remove-with-snapshot/migration/restore | User-initiated | `~/.local/share/boreal/snapshots/flatpak`, `~/.local/share/boreal/migrations`, `~/.local/share/boreal/appimages` | Persist until user deletes or retention cleanup; migration revert window | List/restore/remove via CLI/GUI; never auto-deleted by cache clear | `crates/boreal-backends/src/flatpak.rs` (`snapshot_app_data`, `restore_snapshot`, `execute_migration`), `crates/boreal-backends/src/appimage.rs` |
| 15 | Blueprint imports and exports | CLI `blueprint export/diff/apply`, GUI blueprint view | Export/import local workstation state YAML and apply plans | Local file path chosen by user; optional user-supplied HTTPS remote | Local or external (only user-supplied remote URI) | User runs blueprint export/diff/apply or GUI action | User-initiated | User-chosen file; no hidden remote copy | User-managed; blueprint file persists where saved | Choose file; refuse remote; edit YAML; no auto-upload | `crates/boreal-cli/src/commands.rs` (`cmd_blueprint`, `collect_live_blueprint_and_state`), `crates/boreal-cli/src/blueprint_apply.rs`, `crates/boreal-core/src/blueprint.rs` |
| 16 | D-Bus session/system communication | GUI/CLI/daemon/helper | Catalog reload/status queries, search-provider/KRunner integration, Flatpak/DNF5/fwupd queries, privileged helper operations | Local session/system D-Bus: `dev.boreal.Store1`, `dev.boreal.Helper1`, `org.rpm.dnf.v0`, `org.freedesktop.fwupd`, `org.freedesktop.PolicyKit1`, `org.freedesktop.UPower`, NetworkManager (metered status) | Local IPC (system bus daemons may make their own external requests) | App launch, operations, sync, background probes | User-initiated or app startup/status probe | No D-Bus message log persisted by Boreal | Boreal stores no D-Bus traffic | Avoid/disable operations; system bus policy; inspect with `boreal`/dbus tools | `crates/boreald/src/service.rs`, `crates/boreal-helper/src/{service,polkit}.rs`, `crates/boreal-gui/src/daemon_client.rs`, `crates/boreal-backends/src/{flatpak,dnf5,fwupd}.rs` |
| 17 | Privileged helper and sudo elevation | `boreal-helper` system D-Bus service; GUI `sudo_askpass` bridge | Perform Polkit-authorized repository/DNF5/bootc/staged-RPM actions; `sudo -A` fallback for system Flatpak/dnf5 commands requiring password | Local system D-Bus/polkit; local subprocesses (`dnf5`, `flatpak`, `bootc`); `sudo` askpass socket under `$XDG_RUNTIME_DIR` (token-protected) | Local privilege boundary; executed tools may contact remote repos | User authorises elevated action | User-initiated | No password persistence; helper state/coordination in `state.db`, staged RPM cache `/var/cache/boreal-helper/rpms` | Staged RPMs short TTL/cleanup; transaction journal local | Cancel/deny auth; Polkit/SELinux policy; sudo prompt explains reason | `crates/boreal-helper/src/{service,polkit,validate}.rs`, `crates/boreal-gui/src/sudo_askpass.rs`, `packaging/polkit`, `packaging/selinux` |
| 18 | Environment variables and subprocess execution | All crates | Detect paths, desktop, GPU/theme/network; invoke package tools/privileged actions | Local environment and child processes (`flatpak`, `dnf5`, `rpm`, `bootc`, `systemctl`, `gsettings`, `brew`, `distrobox`, `toolbox`, `mise`, `sudo`, `curl` for remote blueprint) | Local; child tools may access network depending on operation | App startup, host probes, package operations | Automatic for probes; user-initiated for operations | Environment values not persisted except sanitised diagnostics; subprocess stdout/stderr used for operation results/console | Transient | Inspect source/config; avoid operations; environment controls; no telemetry | `crates/boreal-backends/src/{flatpak,dnf5,host,devtools,coexistence,appimage}.rs`, `crates/boreal-gui/src/sudo_askpass.rs`, `crates/boreal-gui/src/views/tx_dialog.rs`, `crates/boreal-cli/src/blueprint_apply.rs` |
| 19 | Diagnostics and troubleshooting text | GUI About dialog / Legal & Privacy Data Management; CLI `doctor`/`status` | Help user debug Boreal; preview/copy/save report | Local display/clipboard/user-selected file; CLI stdout | Local (no upload) | User opens About/Data Management export or runs doctor/status | User-initiated | Clipboard/file chosen by user; `state.db` catalogue/daemon state referenced; no server | User-managed file/clipboard; nothing uploaded automatically | Preview sanitised report; copy/save manually; no upload; redaction removes usernames/hostnames/IP/MAC/serials/tokens/cookies/credentials/sensitive env/query params | `crates/boreal-core/src/privacy.rs` (`sanitize_diagnostics`), `crates/boreal-gui/src/views/dialogs.rs` (`open_about_dialog`), `crates/boreal-gui/src/views/legal.rs`, `crates/boreal-cli/src/commands.rs` (`cmd_doctor`, `cmd_status`) |
| 20 | Local configuration | GUI preferences, CLI settings/state, GitHub source list | Persist UI preferences (theme, mode, status-bar, default tab, auto sync, library search, first-launch acknowledgement) and user-added GitHub repository sources | Local config files | Local | User changes preferences, finishes welcome, or adds/toggles/removes a GitHub repository source | User-initiated | `~/.config/boreal/ui-settings.json`, `~/.config/boreal/github-repos.json` | Persists until changed or reset; GitHub sources until removed | Reset preferences/restore welcome in Data Management; add/remove sources in Preferences → Sources or `boreal github`; delete files | `crates/boreal-gui/src/state.rs` (`UiSettings`, `load_for_paths`, `save_for_paths`), `crates/boreal-core/src/github_sources.rs` (`GitHubRepoStore`), `crates/boreal-gui/src/views/dialogs.rs`, `crates/boreal-cli/src/commands.rs` (`cmd_github`) |
| 21 | Background services and desktop integrations | `boreald` (D-Bus activation, idle exit), `boreal-sync.timer` if enabled, GNOME Shell search provider, KRunner plugin, pop-launcher plugin | On-demand session service, periodic local sync when user enables timer, local search integration | Local D-Bus / local `boreal search --json`; no external telemetry | Local | D-Bus activation/desktop search/user-enabled timer | User-triggered or explicitly enabled timer; daemon exits after idle timeout | Systemd user units, desktop files, state DB; search-provider config files | Units/files persist until uninstall; timer only if enabled | Disable/remove timer; uninstall; no auto network apart from sync rules | `crates/boreald/src/{service,main,sync_main,search_providers}.rs`, `packaging/systemd/user/*`, `packaging/desktop/*`, `packaging/pop-launcher/*` |
| 22 | External website links | GUI About, legal centre, vendor dialog, detail/vendor links, blueprint/document links | Open user-selected documentation/vendor pages in default browser | External `http(s)` URLs displayed by Boreal or in catalogue/vendor metadata | External (browser request reveals IP/user agent to site) | User clicks external link/button | User-initiated | Browser history/cookies controlled by browser, not Boreal | Browser-controlled | Do not click; inspect displayed URL/tooltip; Boreal blocks non-HTTP(S) schemes | `crates/boreal-gui/src/views/vendor_apps.rs` (`open_uri`), `crates/boreal-gui/src/views/detail.rs` (`launch_safe_url`), `crates/boreal-gui/src/views/legal.rs` |

## Local storage and retention

- `~/.cache/boreal/`: `catalog.g<N>.db` and `catalog.current` SQLite
  catalogue; `media/` WebP icon/screenshot cache; `downloads/` vendor package
  downloads; `sync.lock`. Catalogue generations are swapped and old generations
  are garbage-collected; media cache is LRU-bounded; downloads persist until
  cleared.
- `~/.local/state/boreal/state.db`: SQLite state database containing
  `media_cache`, `tx_journal`/`tx_steps`, `boot_coordination`, `auto_masks`,
  `user_pins`, `coexistence_backup` and related state (see `crates/boreal-core/src/db.rs`).
- `~/.local/share/boreal/`: `snapshots/` (Flatpak app-data snapshots),
  `migrations/` (migration backups/snapshots), `appimages/` (integrated
  AppImages), `vendor.d/`, `curated.d/`, locales and installed desktop assets.
- `~/.config/boreal/`: `ui-settings.json` preferences, `github-repos.json`
  user-added GitHub repository sources, and optional user overrides in
  `curated.d/`/`vendor.d/` if present.
- Flatpak/DNF5 system state (`/var/lib/flatpak`, `~/.local/share/flatpak`,
  `/var/lib/dnf`, rpmdb, `/var/cache/libdnf5`) is read and operated on through
  system tools; Boreal does not copy package downloads into its own database
  except the documented vendor download cache.
- `/run/user/<uid>/boreal-icons-v2/` and temporary files created during GUI
  runtime; icon cache is regenerated at runtime.
- `/var/cache/boreal-helper/rpms` (staged local RPMs for privileged helper;
  managed by `boreal-helper` with TTL) and transaction journal entries.

## Boreal-controlled versus third-party/system behaviour

Boreal controls its own catalogue builder, SQLite databases, media/vendor
download clients, blueprint fetcher, UI preferences, diagnostics sanitiser and
release scripts. It does **not** control the network behaviour of Flatpak,
dnf5daemon/DNF5, rpm, fwupd, NetworkManager, UPower, GitHub, Flathub, Fedora
repositories, vendor download servers or websites opened in a browser. Those
components may send their own requests, collect their own logs or apply their
own retention policies. Their configurations and policies apply independently
of Boreal.

## Telemetry, tracking, advertising and cookie findings

Source audit at this revision found no telemetry/analytics/advertising SDKs,
no remote logging/crash-report upload endpoint, no persistent cookie jar or
account credential store, and no persistent search history. The only cookies
are those potentially managed by external tools (Flatpak/dnf5/fwupd/browser)
outside Boreal's code. If future code adds any network endpoint, diagnostic
upload or analytics integration, this audit and `PRIVACY.md` must be updated
and the change reviewed before release.

## Confidential material

Confidential IP reviews, patent-sensitivity research and proprietary
architectural details are deliberately kept outside this public repository and
outside this audit.
