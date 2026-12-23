<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boreal Architecture Guide

This document is the developer reference for **Boreal's** crate topology, privilege boundaries, D-Bus contracts, SQLite generation-swap storage model, 4-stage hybrid search pipeline, 4-pillar trust engine, and empirically verified Fedora Linux 45 runtime invariants.

---

## 1. System Topology & Privilege Boundaries

Boreal runs strictly as a **host-native** installation (never inside a Flatpak sandbox) so it can communicate cleanly with `dnf5daemon-server`, `libflatpak`, `fwupd`, `rpm-ostree`, `bootc`, host containers, and `/usr/share/swcatalog` while enforcing strict least privilege and **0 MiB idle RAM**:

```mermaid
flowchart LR
    subgraph UserSession["Unprivileged User Session (0 MiB Idle After 45s)"]
        GUI["boreal-gui (GTK4/Libadwaita)"]
        QT["boreal-qt (Optional Qt6/QML)"]
        CLI["boreal (CLI + ratatui TUI, 0 GTK)"]
        SEARCH["GNOME SearchProvider2 / KRunner1 / pop-launcher"]
        SYNC["boreal-sync (systemd --user timer)"]
        CAT[("catalog.gN.db (SQLite WAL RO)")]
        STATE[("state.db (Durable WAL FULL)")]
        DAEMON["boreald (dev.boreal.Store1, 45s idle exit)"]
    end

    subgraph SystemBus["System D-Bus & Privileged Daemons"]
        DNF5["org.rpm.dnf.v0 (dnf5daemon-server, RAII sessions)"]
        FPSYS["org.freedesktop.Flatpak.SystemHelper"]
        FWUPD["org.freedesktop.fwupd"]
        OSTREE["org.projectatomic.rpmostree1 (P2P)"]
        HELPER["boreal-helper (dev.boreal.Helper1, 30s idle exit)"]
        POLKIT["polkitd (org.freedesktop.PolicyKit1)"]
    end

    GUI -->|"RO mmap (<5ms Frame-1)"| CAT
    GUI -->|"Session D-Bus"| DAEMON
    QT -->|"Session D-Bus"| DAEMON
    CLI -->|"RO WAL / Session D-Bus"| DAEMON
    SEARCH -->|"Session D-Bus / CLI JSON"| DAEMON
    SYNC -->|"Atomic symlink swap"| CAT
    SYNC -.->|"NotifyCatalogUpdated"| DAEMON
    DAEMON --> STATE

    DAEMON -->|"Pipe FD (Rpm.list_fd)"| DNF5
    DAEMON -->|"Flatpak ops"| FPSYS
    DAEMON -->|"OwnedFd .cab"| FWUPD
    DAEMON -->|"P2P D-Bus"| OSTREE
    DAEMON -->|"OwnedFd only (0 $HOME paths)"| HELPER

    DNF5 --> POLKIT
    FPSYS --> POLKIT
    FWUPD --> POLKIT
    OSTREE --> POLKIT
    HELPER --> POLKIT
```

### Zero-Idle-RAM Lifecycle

* **`boreal-gui` / `boreal-qt`:** Never use `--gapplication-service` or `app.hold()`. Closing the last window terminates the GUI process immediately.
* **`boreald` (`dev.boreal.Store1`):** Activated on demand via Session D-Bus. `IdleTracker` tracks `active_jobs` (`AtomicUsize`) and `last_activity`; once `active_jobs == 0` continuously for `45s` (`--idle-timeout-sec=45`), it checkpoints `state.db` (`WAL TRUNCATE`), closes any ephemeral `dnf5daemon` sessions, and exits cleanly (`0 MiB` idle).
* **`boreal-helper` (`dev.boreal.Helper1`):** Activated on demand via System D-Bus. Exits cleanly after `30s` of inactivity (`--idle-timeout-sec=30`) once all jobs complete and expired staged RPMs are swept.

---

## 2. Crate & Frontend Map

| Path | Package / Artifact | Responsibility | Key Dependency Boundaries |
|---|---|---|---|
| `crates/boreal-core` | `boreal-core` (lib) | Domain types, SQLite 3.54 schema (`CatalogDb`, `CatalogBuilder`, `StateDb`), 4-stage `SearchEngine`, `vercmp`, 3-stage `IdentityMerger`, 4-pillar `trust` engine, `blueprint` YAML (`serde-saphyr`), Btrfs/split-`/boot` `LayoutProbe`, canonical `BorealPaths`, embedded legal documents (`legal`), offline third-party licence data (`third_party`), contextual safety notices (`notices`), diagnostic sanitiser (`privacy`), and safe local data inspection/cleanup helpers (`data_management`), plus user-configured GitHub repository sources (`github_sources`). | Features: `bundled-sqlite` (default dev) vs. `system-sqlite` (unvendored Fedora RPM). Zero GUI, zero root. |
| `crates/boreal-appstream` | `boreal-appstream` (lib) | Zero-DOM streaming AppStream XML parser (`quick-xml`, `flate2`, `zstd`, `blake3`), 2-pass `<component merge="...">`, untagged `xml:lang` fallback resolution, HTML entity unescaping, CLI/ID overlay loaders, hostile XML depth/size limits. | Pure Rust; no `libappstream` or `libxmlb`. |
| `crates/boreal-backends` | `boreal-backends` (lib) | Async backend traits & adapters: `Dnf5Backend` (`org.rpm.dnf.v0`), `FlatpakBackend` (overrides, snapshots, commit rollback, 6-phase migration), `FwupdBackend`, `AtomicBackend` (`bootc`/`rpm-ostree`), `DevToolsBackend` (Homebrew, Distrobox, `mise`, `sysext`), `LocalAppImageBackend`, `TwoLaneClassifier`, `CoexistenceManager`, `GuardedBackend<T>` circuit breakers, `HostProbe`. | Async `tokio` + `zbus`; zero GTK. |
| `crates/boreal-media` | `boreal-media` (lib) | Hybrid GPU policy (`apply_pre_gtk_gpu_policy`), sandboxed image decode pipeline, HTTP/2 coalesced downloads, HiDPI WebP thumbnail transcoding, 256 MiB disk LRU, and 32 MiB byte-accounted GPU texture cache. | Isolates media & GPU policies cleanly from core/CLI. |
| `crates/boreald` | `boreald`, `boreal-sync` (bins) | Session D-Bus service (`dev.boreal.Store1`), startup crash recovery (`tx_journal`), desktop search providers (`SearchProvider2`, `KRunner1`), 45 s `IdleTracker`, and `boreal-sync` oneshot catalog builder. | Installed to `/usr/libexec/{boreald,boreal-sync}`. |
| `crates/boreal-helper` | `boreal-helper` (bin) | Ultra-minimal root System D-Bus service (`dev.boreal.Helper1`), custom `zbus` Polkit `Authority` proxy, strict allowlist validators, concurrency-limited subprocess runner, 30 s `IdleTracker`. | Installed to `/usr/libexec/boreal-helper`. Zero AppStream, zero Flatpak, zero shell execution. |
| `crates/boreal-cli` | `boreal` (bin) | Complete headless CLI (`clap`, `--json`, `--yaml`, `--format=rofi\|fuzzel\|wofi`, `--waybar-json`, offline `legal`/`license`/`licenses`/`privacy` commands) and interactive 7-tab `ratatui` TUI. | **Strictly 0 GTK/Adwaita/Wayland/X11 dependencies** (verified in CI via `cargo tree` + `ldd`). |
| `crates/boreal-gui` | `boreal-gui` (bin) | Native GTK4/Libadwaita storefront (`AdwNavigationSplitView`, Standard/Power progressive disclosure, 5-tab Lifecycle Cockpit, Two-Lane Updates, Sideload Inspector, native Legal & Privacy centre, first-launch welcome, Data Management, sanitised Diagnostics & Export, contextual safety notices, GitHub repository sources in Preferences → Sources, `--perf-trace`). | Opens `catalog.current` RO on Frame-1; links no `libdnf5`, `libappstream`, WebKit, or remote legal pages. |
| `frontends/boreal-qt` | `boreal-qt` (optional C++20/QML bin) | Thin Qt6 / QML / optional KF6Kirigami frontend built with CMake (`%bcond qt 0`, `--with qt`) speaking exclusively to `dev.boreal.Store1`. | Zero Rust/backend duplication; native KDE Plasma Breeze/SSD integration. |

---

## 3. Canonical D-Bus Contracts

### 3.1 Session Bus: `dev.boreal.Store1` (Owned by `/usr/libexec/boreald`)

* **Primary Object Path:** `/dev/boreal/Store1`
* **Interfaces:**
  * `dev.boreal.Store1.Catalog`
    * `GetHostProfile() -> (s json)` — returns detected `HostProfile` (Mutable vs. Atomic `bootc`/`rpm-ostree`, variants, active backends).
    * `Search(s query, s filters_json) -> (s hits_json)` — executes 4-stage hybrid search over `catalog.current`.
    * `GetApp(s canonical_id) -> (s detail_json)` — returns `AppDetailDto` (`app`, `packages`, `binaries`, `permissions`, `anti_features`, 4-pillar `trust`).
    * `CatalogStats() -> (s stats_json)` — returns generation number, indexed app/package/binary counts, and timestamps.
    * `TriggerSync(b force) -> (s report_json)` — runs incremental/forced catalog sync and emits `CatalogUpdated`.
    * `NotifyCatalogUpdated(t generation)` — called by `boreal-sync` after atomic symlink swap to hot-reload `CatalogDb` and emit `CatalogUpdated(generation)`.
    * Signal: `CatalogUpdated(t generation)`
  * `dev.boreal.Store1.Updates`
    * `GetUpdatePlan() -> (s two_lane_plan_json)` — returns reconciled Lane 1 (Live) + Lane 2 (Offline/Reboot) plan plus `fwupd` TPM2/LUKS advisory metadata.
    * `GetCoexistenceStatus() -> (s status_json)` — inspects `/system-update`, GNOME Software 51, and KDE Discover 6.8 state.
  * `dev.boreal.Store1.Transactions`
    * `ListQueue() -> (s queue_json)` — returns durable `tx_journal` entries from `state.db`.
    * `EnqueuePlan(s backend, s operation, s targets_json) -> (s tx_id)` — persists UUIDv7 transaction in `state.db`.
    * `CancelTx(s tx_id) -> (b canceled, s detail)` — enforces phase-aware cancellation (blocks once `Committing`).
  * `dev.boreal.Store1.Permissions`
    * `GetFlatpakOverrides(s app_id) -> (s perms_json)` — returns effective layered Flatpak permissions (Portals vs. static holes + overrides).
    * `ResetFlatpakOverrides(s app_id) -> (b ok)` — removes user override file to restore defaults.
* **Desktop Search Provider Endpoints:**
  * `/dev/boreal/Store1/SearchProvider` — `org.gnome.Shell.SearchProvider2` (`GetInitialResultSet`, `GetSubsearchResultSet`, `GetResultMetas`, `ActivateResult`, `LaunchSearch`).
  * `/dev/boreal/Store1/KRunner` — `org.kde.krunner1` (`Match`, `Actions`, `Run`).

### 3.2 System Bus: `dev.boreal.Helper1` (Owned by `/usr/libexec/boreal-helper`)

* **Primary Object Path:** `/dev/boreal/Helper1`
* **Async Job Object Paths:** `/dev/boreal/Helper1/jobs/<uuid>` implementing `dev.boreal.Helper1.Job` (`Status`, `ExitCode`, `Stdout`, `Stderr`, `Error` properties + `Completed(i exit_code, s status)` signal).
* **Hard Invariants:**
  * Zero shell execution (`Command::new("/usr/bin/...")`, `env_clear()`, `PATH=/usr/sbin:/usr/bin`, explicit `--` option separators).
  * Global concurrency semaphore: max 1 mutating job + max 1 read-only `dnf5` subprocess.
  * Hard-rejects all `Dnf*` methods when `/run/ostree-booted` exists.
  * Local `.repo` and `.rpm` inputs arrive exclusively as D-Bus `OwnedFd` file descriptors — `boreal-helper` never opens paths inside `/home` (`ProtectHome=yes` + zero `user_home_t` in SELinux policy).

| Method | Polkit Action | Default Auth | Key Validation / Confinement |
|---|---|---|---|
| `DnfHistoryUndoPlan(t tx_id)` | `dev.boreal.helper.dnf.inspect` | `yes` (active) | Read-only `dnf5 history undo --assumeno -- <tx_id>` |
| `DnfHistoryUndoExecute(t tx_id, b skip_unavailable, b ignore_extras)` | `dev.boreal.helper.dnf.history-undo` | `auth_admin_keep` | Uses verified F45 flags (`--skip-unavailable`, `--ignore-extras`), blocks protected packages |
| `DnfHistoryRollbackExecute(t tx_id)` | `dev.boreal.helper.dnf.history-rollback` | `auth_admin_keep` | Protected-package guard (`systemd`, `glibc`, `dnf5`, running kernel) |
| `DnfRepoAddFromFd(h repo_fd, s slug)` | `dev.boreal.helper.repo.manage` | `auth_admin` (uncached) | Single-section INI allowlist; writes `/etc/yum.repos.d/boreal-<slug>.repo` via `O_CREAT\|O_EXCL`; forbids `gpgcheck=0`, `sslverify=0`, and colliding repo IDs |
| `DnfRepoRemove(s repo_id)` | `dev.boreal.helper.repo.manage` | `auth_admin` (uncached) | Refuses `/usr/share/dnf5/repos.d` and `/etc/distro.repos.d` |
| `DnfCoprSet(s owner_project, b enabled)` | `dev.boreal.helper.repo.copr` | `auth_admin` (uncached) | Regex `^(@?[a-zA-Z0-9][a-zA-Z0-9._-]*)/([a-zA-Z0-9][a-zA-Z0-9._-]*)$` |
| `DnfStageLocalRpmFromFd(h rpm_fd, s sha256_hex)` | `dev.boreal.helper.dnf.stage-rpm` | `auth_admin_keep` | `S_ISREG`, RPM magic `\xed\xab\xee\xdb`, `<= 1 GiB`, 1 active file/UID, SHA-256 check, staged on-disk in `/var/cache/boreal-helper/rpms/` (10 min TTL) |
| `BootcStatus()` | `dev.boreal.helper.bootc.inspect` | `yes` (active) | `/usr/bin/bootc status --format=json` (only on `/run/ostree-booted`) |
| `BootcUpgrade(b download_only)` | `dev.boreal.helper.bootc.upgrade` | `auth_admin_keep` | `/usr/bin/bootc upgrade [--download-only]` |
| `BootcSwitch(s image_ref)` | `dev.boreal.helper.bootc.switch` | `auth_admin` (uncached) | Hardcodes `--transport registry -- <validated_oci_ref>` (blocks `oci-archive:`/`dir:` smuggling) |
| `BootcRollback()` | `dev.boreal.helper.bootc.rollback` | `auth_admin_keep` | `/usr/bin/bootc rollback` |
| `SysextRefresh(s action)` | `dev.boreal.helper.sysext.manage` | `auth_admin_keep` | Strict allowlist: `merge \| unmerge \| refresh` |

---

## 4. Two-Database SQLite 3.54 Storage & Atomic Generation Swap

Boreal separates **rebuildable catalog indexes** from **power-loss-durable user state**:

1. **Disposable Catalog (`$XDG_CACHE_HOME/boreal/catalog.g<N>.db` + `catalog.current` symlink):**
   * **Bulk Build (`CatalogBuilder`):** Builds a new generation `catalog.g<N+1>.db` off to the side with `journal_mode=OFF`, `synchronous=OFF`, `locking_mode=EXCLUSIVE`, populates `apps`, `packages`, `binaries`, `app_permissions`, `app_anti_features`, `advisories`, `search_docs` (`fts_main` unicode61), `search_short_docs` (`fts_short_tri` trigram), `sync_state`, and `home_cache`.
   * **Atomic Cutover:** Runs `PRAGMA foreign_key_check; ANALYZE; PRAGMA optimize;`, switches to `WAL` + `wal_checkpoint(TRUNCATE)`, `fsync`s the file and directory, and atomically swaps `catalog.current.tmp` → `catalog.current` (`rename`). Readers suffer **0.0 ms write stalls**.
   * **Safe GC:** Each active reader holds a shared `flock(LOCK_SH)` on `catalog.g<N>.use`; old generations are unlinked only when a non-blocking `flock(LOCK_EX|LOCK_NB)` succeeds.
   * **Reader PRAGMAs:** `query_only=ON`, `trusted_schema=OFF`, `mmap_size=33554432` (32 MiB cap for bounded `VmRSS`), `cache_size=-8000`.
2. **Durable State (`$XDG_STATE_HOME/boreal/state.db`):**
   * Configured with `journal_mode=WAL`, `synchronous=FULL`, `trusted_schema=OFF`, `foreign_keys=ON`.
   * Stores `tx_journal`, `tx_steps`, `boot_coordination`, `auto_masks`, `user_pins`, `media_cache`, and `coexistence_backup`.

---

## 5. 4-Stage Sub-10ms Hybrid Search Pipeline

GUI queries are debounced at **16 ms** (1 frame at 60 Hz) and protected by an `AtomicU64` generation counter + `rusqlite::InterruptHandle` (`sqlite3_interrupt()` cancels superseded queries in `<0.2 ms`). `SearchEngine` parses structured operators (`bin:`, `rpm:`, `flatpak:`, `installed:`, `verified:`, `cat:`, `cve:`) and runs up to four stages:

1. **Stage 1 — Exact & Prefix B-Tree Seek (`<0.6 ms`, cap 40):** Direct indexed lookups on `apps.name_norm`, `binaries.bin_name_norm`, and `packages.pkg_name_norm` (e.g., `rg` → `ripgrep` in `<0.4 ms`).
2. **Stage 2 — FTS5 BM25 Recall (`<2.2 ms`, cap 150):** External-content `fts_main` (`unicode61 remove_diacritics 2 tokenchars '+#'`, `prefix='2 3'`) with column weights `name(12), bin(10), pkg(8), summary(4), keywords(5), categories(3), desc(1)`.
3. **Stage 3 — Conditional Trigram Infix & Typo Rescue (`<2.0 ms`):** Fires only when `<40` hits and query length `>= 3` against compact identifier-only `fts_short_tri` (`ffmp` → `ffmpeg`; overlapping 3-gram `OR` rescue `firfox` → `firefox` when `<15` hits).
4. **Stage 4 — In-Memory `nucleo-matcher` + `strsim` Re-Rank (`<1.2 ms` over `<=200` candidates):** Combines fuzzy score, exact boosts, kind weights (`desktop +24`, `cli_curated +20`, `cli_tool +8`, `library -45` suppressed unless query targets libs/devel), provenance tier, installed/favorite affinity, and bounded `ln(1 + popularity)`.

---

## 6. 4-Pillar Trust & Capability Rules

1. **Pillar 1 — Provenance Tier (1–5):**
   * **Tier 1 (Official / Verified FOSS · Open Build):** Signed by active Fedora keys under `/usr/share/pki/rpm-gpg/` from official Fedora origins **OR** Flathub `verified == "true"` with OSI/FSF-approved SPDX license (`spdx` crate), no `proprietary` tag / closed `extra-data`, and a public build log or manifest (accurately classifying Firefox MPL-2.0 as Tier 1 while placing 165 verified proprietary Flathub apps in Tier 2).
   * **Tier 2:** Verified upstream closed-source/external binary, `fedora-third-party` vendor GPG repo, or Sigstore/Cosign-attested AppImage.
   * **Tier 3:** Community-packaged open recipe (unverified Flathub, Homebrew Core, GPG-signed community RPM repos).
   * **Tier 4:** Unreviewed third-party/personal repo (COPR, custom `.repo`) — requires explicit consent.
   * **Tier 5:** Unsigned local `.rpm` or unattested local `.AppImage`.
2. **Pillar 2 — Confinement Monotonicity (Anti-Paradox Law):**
   `Strict Sandbox > Scoped Sandbox > Escape-Capable Sandbox >= Unsandboxed Host`.
   Unsandboxed RPMs, Homebrew binaries, or raw AppImages can **never** display a higher confinement rating than a sandboxed Flatpak lacking escape holes (`--filesystem=host`, `org.freedesktop.Flatpak`, `org.freedesktop.systemd1`).
3. **Pillar 3 — Anti-Features & Maintenance Health:** Machine-detected flags (`EOL_RUNTIME`, `KNOWN_CVE`, `PROPRIETARY_LICENSE`, `STALE_UPSTREAM`, `OPAQUE_BINARY`) paired with optional evidence-cited overlays.
4. **Pillar 4 — Desktop & Hardware Fit:** Local Wayland / fractional scaling / VA-API / NVDEC inspection without telemetry or app-list uploads.

---

## 7. Live-Verified Fedora 45 Engineering Invariants

Every invariant below was discovered and verified directly against live Fedora Linux 45 binaries and policies:

* **`dnf5daemon-server` 17-Key Allowlist:** `Session::setup_base()` permits only 17 unprivileged `"config"` keys (`SafeDnfConfigKey` closed enum); passing unknown keys triggers non-interactive Polkit failure. `optional_metadata_types` is passed top-level, never inside `"config"`.
* **`Offline.clean_with_options` Disassembly Fix:** Upstream `Offline.xml` swaps the signatures of `clean` and `clean_with_options`. Boreal calls `Offline.clean_with_options({"interactive": true})` and probes live `Introspect()`.
* **No RPM Lane Splitting (`dnf5#2997`):** Executing any live RPM transaction invalidates a staged offline transaction (`OfflineTransactionState::invalidate()`). Pending RPM updates are therefore either applied as one whole-batch live transaction (only when zero core-OS/shared-library packages are touched and no offline update is staged) or staged as one atomic `dnf5 offline` transaction.
* **Official Fedora GPG Key Path:** Fedora 45 stores release GPG keys in `/usr/share/pki/rpm-gpg/` (`/etc/pki/rpm-gpg/` is empty by default and used only as secondary fallback).
* **Out-of-Order `xml:lang` & 2-Pass AppStream Merge:** Over 430 live Flathub apps place localized `<name xml:lang="...">` before the untagged `C` fallback; `boreal-appstream` explicitly checks for absence of `xml:lang` and runs a 2-pass `<component merge="...">` overlay pass.
* **Hybrid NVIDIA dGPU Wake Prevention:** Line 1 of `boreal-gui`'s `fn main()` calls `boreal_media::apply_pre_gtk_gpu_policy()` synchronously while single-threaded (satisfying Rust 2024 `set_var` safety) to set `GSK_RENDERER=gl` (not deprecated `ngl`) + `GDK_DISABLE=vulkan` when an iGPU (`boot_vga=1`) coexists with a secondary NVIDIA GPU.
* **SELinux & Systemd Confinement:** `boreal-helper.service` omits `NoNewPrivileges=yes`, `ProtectSystem=strict`, `PrivateNetwork=yes`, and `RestrictNamespaces=yes` (which break RPM scriptlets, `bootc`, and SELinux transitions) and relies on Polkit + FD-only inputs + `boreal_helper_t` transitions to real Fedora 45 types `rpm_t` (`dnf5`) and `install_t` (`bootc`).
* **Honest Btrfs Split-`/boot` Guardrail (`LayoutProbe`):** Detects stock Fedora's Btrfs `/` + separate `ext4 /boot` layout (`UnsafeSplitBoot`) and refuses unsafe OS-level Btrfs rollbacks while still utilizing Btrfs `FICLONE` reflinks safely for `~/.var/app` snapshots.
* **`fwupd` Desktop Sentinel & TPM2/LUKS Guard:** Properly treats `BatteryLevel == 101` (`FWUPD_BATTERY_LEVEL_INVALID`) as AC-powered desktop hardware and enforces a 2-step boot sequence + TPM2/LUKS recovery key checklist whenever both a UEFI capsule and `dnf5 offline` update are pending.

---

## 8. Privacy, Legal & Data Management Architecture

Boreal 0.3.6+ adds an offline, native trust layer shared between the GUI and CLI:

* **Single legal source of truth (`crates/boreal-core/src/legal.rs`):** Embeds `PRIVACY.md`, `TERMS.md`, `DISCLAIMER.md`, `LICENSE`, `COPYRIGHT`, `TRADEMARK.md` and `SECURITY.md` with `include_str!`, a version/last-updated date, stable document IDs and the Legal & Privacy overview. The GUI Legal & Privacy centre and `boreal legal`/`license`/`privacy` render the same text; the official unmodified GPL-3.0-or-later English text remains controlling. No WebKit, browser or network request is involved.
* **Third-party licence data (`crates/boreal-core/src/third_party.rs`, `data/third-party-licenses.json`):** `scripts/check-license-compliance.py --write` generates both `THIRD-PARTY-NOTICES.md` and the embedded JSON dataset from `Cargo.lock`/`cargo metadata --locked` plus Fedora system-library metadata. Identical licence texts are deduplicated by content hash; package entries retain exact versions, SPDX expressions, direct/transitive/system kind, bundled flag, copyright notices, MPL source-availability notes and verified HTTPS links. `--check` verifies both outputs in CI.
* **Diagnostic sanitiser (`crates/boreal-core/src/privacy.rs`):** `sanitize_diagnostics` is applied to About Boreal debug info and the Diagnostics & Export preview/copy/save. It redacts usernames/home paths, hostnames, IP/MAC addresses, serials/device IDs, tokens, API keys, cookies, credentials, sensitive environment values, private repository URLs and sensitive URL query parameters; nothing is uploaded automatically.
* **Data Management safety (`crates/boreal-core/src/data_management.rs`):** Inspects live sizes without following symlinks and exposes confirmed cleanup confined to Boreal-managed cache/journal paths. Active operations and locked state databases abort cleanup; active/staged-reboot/recovery journal entries, snapshots, installed apps, user app data and credentials are never removed.
* **Contextual notices & external links (`crates/boreal-core/src/notices.rs`, `crates/boreal-gui/src/views/widgets.rs`):** Severity-appropriate inline notices for unverified apps, sideloads, third-party repositories, elevated operations, firmware updates, migrations, removal and diagnostic exports. Every external HTTP(S) link opened by Boreal confirms the exact destination first.
* **First-launch welcome (`crates/boreal-gui/src/views/legal.rs`, `UiSettings`):** Shown once per profile after Frame-1 paint; acknowledgement is persisted in `ui-settings.json`. Existing profiles without the field are treated as already acknowledged, and auto-sync waits until dismissal. No acceptance checkbox, account or marketing consent exists.
* **Transparency documentation:** `docs/DATA-FLOW-AUDIT.md` records the verified source-level data flows and retention; `PRIVACY.md`, `TERMS.md` and `DISCLAIMER.md` are informational documents that do not restrict GPL-3.0-or-later rights.
* **GitHub repository sources (`crates/boreal-core/src/github_sources.rs`, `data/github-sources.json`):** Parses and validates `owner/repo`, `github.com/owner/repo`, or GitHub URLs, deduplicates case-insensitively, and persists enabled/disabled sources atomically in `~/.config/boreal/github-repos.json`. Fresh profiles start from a bundled curated list of 130 verified active repositories with category metadata; the curated list is embedded via `include_str!` and the store file is written on the first add, remove or toggle. The Sources preferences page and `boreal github` CLI share this store; adding, listing or toggling sources is offline, and opening a repository link goes through the external-destination confirmation.
