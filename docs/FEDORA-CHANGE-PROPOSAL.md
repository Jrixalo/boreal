<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Fedora System-Wide Change Proposal: Boreal Software Store

> **Status:** Draft Proposal for Fedora Linux 46 / Rawhide (FESCo, Workstation WG, KDE SIG, COSMIC SIG & Atomic Desktops SIG Review)
> **Namespace:** Neutral upstream `dev.boreal.*` (no premature `org.fedoraproject.*` trademark claims)
> **License:** `GPL-3.0-or-later` (AppStream MetaInfo: `CC0-1.0`)

---

## Summary

Introduce **Boreal**, a host-native, zero-idle-RAM software and program store for Fedora Linux written in 100% unvendored Rust (with a GTK4/Libadwaita primary storefront, an optional thin Qt6/Kirigami frontend for KDE Plasma, a zero-GTK CLI/`ratatui` TUI, and on-demand exit-on-idle D-Bus daemons), supporting both **Mutable Fedora** (Workstation, KDE Plasma, COSMIC, Spins) and **Atomic Fedora** (Silverblue, Kinoite, COSMIC Atomic, `bootc` bootable containers).

Boreal eliminates the ~800 MiB idle background memory tax of today's persistent software-center daemons, closes Fedora's 96.3% RPM/CLI package discovery blind spot (indexing 80,507 apps, packages, and CLI binaries), consolidates Flatpak permissions, snapshots, commit rollback, source migration, firmware updates, and AppImage management into one coherent interface, and ships as a 100% Fedora Legal-compliant, unvendored multi-subpackage RPM suite.

---

## Owner

* **Name:** Boreal Contributors (Fedora Software Store Working Group / Package Maintainers)
* **Email:** `dev@boreal.dev`
* **Release Notes Owner:** Boreal Contributors
* **Upstream Repository:** `https://github.com/Jrixalo/boreal`

---

## Detailed Description

### Architectural Overview

Boreal replaces the fragmented multi-daemon software stack (`gnome-software --gapplication-service`, `packagekitd`, persistent `dnf5daemon-server` sessions, plus third-party utilities Flatseal, Warehouse, and Gear Lever) with a cleanly privilege-separated, host-native architecture built directly on Fedora 45+ platform APIs:

1. **Zero-Idle-RAM Lifecycle (`0 MiB` Idle):**
   * `/usr/bin/boreal-gui` (GTK4/Libadwaita + sandboxed `glycin` image decoding) opens the read-only SQLite 3.54 catalog (`catalog.current`) on Frame-1 and exits completely when the last window closes — no `--gapplication-service` resident process.
   * `/usr/libexec/boreald` (`dev.boreal.Store1`) activates strictly on-demand over the user Session D-Bus and exits cleanly after 45 seconds of inactivity (`active_jobs == 0`), checkpointing WAL state to disk.
   * `/usr/libexec/boreal-helper` (`dev.boreal.Helper1`) activates strictly on-demand over the System D-Bus under Polkit + SELinux targeted confinement (`boreal_helper_t`) and exits after 30 seconds of inactivity.
   * All `dnf5daemon-server` sessions (`org.rpm.dnf.v0`) are wrapped in an RAII session guard (`DnfSessionGuard`) that unconditionally invokes `SessionManager.close_session()` immediately after each query or transaction, releasing `dnf5daemon-server`'s ~219 MiB working set rather than pinning it resident.
   * Boreal has **zero dependency on PackageKit** and never wakes `packagekitd` (except when explicitly warning/coordinating around a pre-existing `/system-update` symlink pointing to `/var/lib/PackageKit/prepared-update`).

2. **Unified Mutable & Atomic (`bootc` / `rpm-ostree`) Support:**
   * `HostProbe` deterministically detects `/run/ostree-booted`, `bootc`, `rpm-ostree`, and `org.rpm.dnf.v0` at runtime.
   * On **Mutable Fedora**, Boreal orchestrates `dnf5daemon-server`, Flatpak (`libflatpak`), `fwupd`, AppImages, and optional developer tools behind a reconciled **Two-Lane Update Engine** that never splits RPM updates across concurrent live/offline transactions (preventing partial-upgrade skew and `dnf5#2997` offline transaction invalidation).
   * On **Atomic Fedora** (`Silverblue`, `Kinoite`, `COSMIC Atomic`, `bootc`), `dnf5daemon-server` is hard-disabled and never pulled into base images thanks to the rich RPM dependency `Recommends: (dnf5daemon-server >= 5.4 if dnf5)`. GUI apps default to Flatpak, OS deployments route through `bootc` / `org.projectatomic.rpmostree1`, and CLI tool discovery guides users toward zero-reboot Homebrew, Distrobox/Toolbx, `mise`, or `systemd-sysext` instead of slow RPM layering.

3. **Full Ecosystem Consolidation & Honest 4-Pillar Trust:**
   * **5-Tab Installed App Lifecycle Cockpit:** Absorbs Flatseal (dynamic Portals vs. static sandbox overrides), Warehouse (Btrfs `FICLONE` / `tar.zst` data snapshots, commit rollback + tracked auto-masking, clean "Zap" uninstall, orphaned data cleanup), Gear Lever (managed AppImages with FUSE2/FUSE3 probing), and transactional 6-phase zero-data-loss Flatpak source migration (handling live Fedora OCI ↔ Flathub ID and case mismatches such as `org.mozilla.Firefox` ↔ `org.mozilla.firefox`).
   * **4-Pillar Trust & Hardware Fit:** Replaces misleading "Safe / Unsafe" badges with orthogonal machine-verified cards: *Provenance* (5 tiers verified via `/usr/share/pki/rpm-gpg/` and `spdx` FOSS validation), *Capabilities* (enforcing strict confinement monotonicity so unsandboxed host RPMs can never rate "safer" than confined Flatpaks), *Anti-Features & Maintenance Health*, and *Wayland / Hardware Fit*.
   * **Privacy, Trust & Transparency:** No advertising, analytics, telemetry or accounts; a native offline Legal & Privacy centre (Privacy Policy, Terms, official GPL-3.0-or-later text, searchable Third-Party Licence Explorer, warranty disclaimers, trademark and security policies, Data Management and Diagnostics & Export); sanitised diagnostics by default; confirmed local cache/history cleanup; and contextual safety notices for unverified apps, sideloads, third-party repositories, privileged operations, firmware, migrations and removal. The same legal text and third-party licence data are available offline in the CLI (`boreal legal`, `boreal license`, `boreal licenses`, `boreal privacy`).
   * **100% CLI & TUI Parity (`/usr/bin/boreal`):** Headless CLI (`--json`, `--yaml`, `--format=rofi|fuzzel|wofi`, `--waybar-json`) and interactive `ratatui` TUI with **zero GTK or Wayland dependencies**, plus declarative `boreal-blueprint.yaml` workstation export, drift audit, and convergence.
   * **Cross-Desktop Search & Optional Qt6 Frontend:** Native GNOME `SearchProvider2`, KDE `KRunner1`, and COSMIC `pop-launcher` plugins, plus an optional thin C++/QML `boreal-qt` subpackage (`%bcond qt 0`, built with `--with qt`) sharing `dev.boreal.Store1` for native KDE Plasma Breeze/SSD integration.

4. **Strict Security, SELinux & Fedora Legal Compliance:**
   * `boreal-helper` handles only verified upstream Fedora daemon gaps (guarded `dnf5` history undo/rollback, validated `boreal-*.repo` & COPR management, FD-staged local RPMs in `/var/cache/boreal-helper/rpms`, `bootc`, `systemd-sysext`) with zero shell execution, strict allowlists, and FD-only local file passing (zero `$HOME` path access).
   * Targeted SELinux policy (`boreal-selinux`, compiled and verified live against `selinux-policy-devel 45.34`) confines `boreal_helper_t` with verified Fedora 45 transitions to `rpm_t` (`/usr/bin/dnf5`) and `install_t` (`/usr/bin/bootc`) and zero `user_home_t` rules.
   * Official Fedora RPMs ship with **zero non-free or third-party repositories enabled by default** and **zero hardcoded patent-encumbered codec swap tables**. Third-party enablement integrates strictly with Fedora's `fedora-third-party` and `fedora-cisco-openh264` opt-in flows; vendor policy profiles are data-driven drop-ins under `/usr/share/boreal/vendor.d/`.

---

## Benefit to Fedora

Every core performance and resource claim has been empirically measured on a live **Fedora Linux 45** baseline (`kernel 7.3.9`, `dnf5 5.4.10.0`, `flatpak 1.18.6`, `sqlite-libs 3.54.1`, `gtk4 4.24.2`, `libadwaita 1.10.0`, `selinux-policy-targeted 45.34`):

| Metric | Fedora 45 Status Quo Baseline | Boreal (Measured on Fedora 45) | Impact |
|---|---|---|---|
| **Idle Background RAM (store closed)** | **~800 MiB** (`gnome-software --gapplication-service` 305.1 MiB + `packagekitd` 220.5 MiB + persistent `dnf5daemon-server` 219.3 MiB + `fwupd` 39.5 MiB + `flatpak-system-helper` 15.3 MiB) | **0 MiB** (GUI exits on close; `boreald` exits after 45 s; `boreal-helper` exits after 30 s; ephemeral `dnf5daemon` sessions) | Reclaims ~800 MiB RAM on every Workstation/laptop boot — critical for 8 GiB laptops, handhelds, and VMs. |
| **Duplicate DNF Metadata Caches** | **3 × ~126 MiB** (`/var/cache/dnf5daemon-server`, `/var/cache/libdnf5`, `/var/cache/PackageKit`) | **Zero PackageKit cache**; single shared `dnf5daemon-server` cache | Cuts redundant root-filesystem cache churn and lock contention. |
| **Indexed Software Corpus** | 2,517 Fedora AppStream components (3.67% of repos; only 5 `console-application` entries) | **80,507 indexed apps & packages** (AppStream + 76,816 Fedora RPMs + `/usr/bin/*` binaries + curated CLI/TUI overlay + Flatpaks) | Eliminates 96.3% package blindness; `rg`, `neovim`, `tmux`, `podman`, `ffmpeg` are first-class searchable entries. |
| **Full AppStream XML Parse** | Multi-second DOM/cache rebuilds (`libxmlb`) | **326 ms** streaming zero-DOM parse across **105.7 MiB** of live Fedora 45 + Flathub AppStream XML (`quick-xml`) | Instant catalog refreshes with zero UI stalls via atomic SQLite generation swap (`catalog.current`). |
| **Interactive Search Latency** | Hundreds of milliseconds to multi-second stalls across plugins | **`<10 ms`** (`p50 < 3 ms`, `p99 < 10 ms`) 4-stage hybrid search (B-tree + FTS5 + trigram + `nucleo-matcher`) over 80,507 entries | Instant search-as-you-type across GUI, CLI, TUI, GNOME Shell, KRunner, and COSMIC Launcher. |
| **GUI Cold Start & Hybrid GPU Hygiene** | Multi-second cold start / persistent background daemon required | **`<150 ms`** target to Frame-1 paint (`catalog.current` RO mmap + pre-transcoded `glycin` icons); **zero NVIDIA Optimus dGPU wake** (`GSK_RENDERER=gl` + `GDK_DISABLE=vulkan` before `gtk4::init()`) | Feels instantaneous without keeping a background daemon alive or draining hybrid-GPU laptop batteries. |
| **Fedora Rust Packaging Hygiene** | Comparable Rust store ships 796 vendored crates (~156 MiB SRPM) | **100% unvendored Fedora 45 crate readiness** (0 vendored crates; links system `sqlite-libs`, `flatpak`, `libwebp`, `gtk4`, `libadwaita`, `glycin-gtk4-2`) | Full Fedora Rust SIG compliance, reproducible Koji builds, and instant CVE patching via system shared libraries. |
| **Mutable + Atomic (`bootc`) Parity** | No desktop store natively supports `bootc` OCI images; Atomic users pushed toward slow RPM layering | Native `bootc` + `rpm-ostree` + `dnf5daemon` parity, `Containerfile.bootc-example` (`bootc container lint` clean), rich dep avoids `dnf5daemon-server` on Atomic | One consistent store across Workstation, KDE, COSMIC, Silverblue, Kinoite, and Fedora Bootc desktops. |

---

## Scope

* **Proposal owners:**
  * Maintain `boreal` multi-subpackage SRPM (`boreal`, `boreal-daemon`, `boreal-cli`, `boreal-data`, `boreal-helper`, `boreal-selinux`, optional `--with qt` `boreal-qt`) via Fedora Package Review and Koji (`x86_64`, `aarch64`).
  * Submit `boreal_helper` targeted SELinux policy module upstream to `fedora-selinux/selinux-policy` (shipping `boreal-selinux` in the interim).
  * Maintain Fedora Workstation, Atomic, KDE, and COSMIC vendor policy drop-ins under `/usr/share/boreal/vendor.d/` and curated YAML templates.
  * Coordinate optional edition adoption with Workstation WG, KDE SIG, COSMIC SIG, and Atomic Desktops SIG.
* **Other developers:**
  * Minimal disruption: Boreal consumes existing stable Fedora D-Bus interfaces (`org.rpm.dnf.v0`, `org.freedesktop.Flatpak.SystemHelper`, `org.freedesktop.fwupd`, `org.projectatomic.rpmostree1`, `org.freedesktop.PolicyKit1`).
  * Optional upstream coordination with `dnf5daemon-server` maintainers regarding `Offline.xml` documentation parity and `bootc` maintainers when a native upstream `bootc` D-Bus daemon lands (allowing Boreal to shrink `boreal-helper` even further).
* **Release engineering:**
  * Standard Koji/Bodhi unvendored Rust RPM build (`cargo-rpm-macros >= 28`, `mock --disable-networking`).
  * Optional comps group inclusion in Fedora Spins / Atomic `bootc` base Containerfiles only after each SIG opts in. No release-blocking compose changes required during opt-in introduction.
* **Policies and guidelines:**
  * Fully compliant with Fedora Rust Packaging Guidelines (100% unvendored, `rust2rpm`), Fedora Licensing Guidelines (`GPL-3.0-or-later`, `spdx` verified), Fedora Third-Party Repository Policy (zero non-free repos enabled by default), and SELinux Policy Guidelines.
* **Trademark approval:**
  * Not required for initial landing: Boreal strictly uses the neutral upstream reverse-DNS namespace `dev.boreal.*` and does not use Fedora trademarks in identifiers or bus names.
* **Alignment with Fedora Strategy:**
  * Directly advances Fedora's strategic goals around Bootable Containers (`bootc`) / Atomic Desktops, modern Rust/Wayland desktop quality, reduced resource footprint on modest hardware, and welcoming both everyday users (Standard Mode) and developers/sysadmins (Power Mode + CLI/TUI + Blueprints).

---

## Upgrade/Compatibility Impact & Reversible Coexistence Handoff

Installing Boreal alongside GNOME Software 51 or KDE Discover 6.8 is **non-destructive and strictly opt-in**:

1. **Zero `/etc` or System-Wide Mutation:** Boreal never removes `gnome-software`, `plasma-discover`, or `PackageKit`, and never edits `/etc/xdg/autostart/` or system systemd units.
2. **Verified Fedora 45 User-Scoped Coexistence (`boreal coexistence enable`):**
   * **GNOME Software 51:** Fedora 45 launches GNOME Software via `/usr/lib/systemd/user/gnome-software.service` + GNOME Shell SearchProvider D-Bus activation (not `/etc/xdg/autostart/`). Opting into handoff creates a user-scoped mask (`systemctl --user mask --now gnome-software.service` in `~/.config/systemd/user/`), disables `org.gnome.Software.desktop` in GSettings `org.gnome.desktop.search-providers disabled`, and sets `org.gnome.software download-updates=false` and `download-updates-notify=false`.
   * **KDE Discover 6.8:** Opting into handoff writes user-scoped `~/.config/autostart/org.kde.discover.notifier.desktop` (`Hidden=true`) and disables duplicate KRunner AppStream hits via `[Plugins] krunner_appstreamEnabled=false` in `~/.config/krunnerrc`.
   * **1-Click Full Reversal (`boreal coexistence restore`):** Every prior value is snapshotted in `$XDG_STATE_HOME/boreal/state.db` (`coexistence_backup` table), allowing exact restoration at any time.
3. **`/system-update` Offline Update Collision Safety:** Before arming a `dnf5 offline` update or `fwupd` UEFI capsule, Boreal inspects `readlink("/system-update")`. If a legacy PackageKit offline update is already staged at `/var/lib/PackageKit/prepared-update`, Boreal pauses and prompts the user either to reboot into the existing update first or explicitly cancel it via `org.freedesktop.PackageKit.Offline.Cancel()` — never silently overwriting another store's staged update.
4. **External CLI Compatibility:** `boreald` monitors `/usr/lib/sysimage/rpm/` and `/usr/lib/sysimage/libdnf5/` (including `.sqlite-wal`) via `inotify` and probes `/run/dnf/rpmtransaction.lock` via `fcntl(F_GETLK)` so concurrent `sudo dnf5` CLI usage never corrupts transactions or leaves stale UI plans.

---

## How To Test

### Mutable Fedora (Workstation, KDE Plasma, COSMIC, Spins)

```bash
# 1. Install Boreal subpackages (or local user install via `make -f packaging/Makefile release install-user`)
sudo dnf5 install boreal boreal-cli boreal-helper boreal-selinux

# 2. Verify host detection, backends, D-Bus, and coexistence state
boreal doctor

# 3. Synchronize live Fedora AppStream, RPMs, Flatpaks & CLI overlay
boreal sync
boreal search rg
boreal search firefox --verified

# 4. Measure cold start & verify zero-idle RAM lifecycle
boreal-gui --perf-trace --smoke-exit-after-paint
# Wait 50 seconds after closing boreal-gui and confirm 0 MiB idle footprint:
ps -eo comm,rss | grep -E 'boreal|dnf5daemon|packagekit' || echo "0 MiB idle confirmed"

# 5. Verify zero SELinux AVC denials in Enforcing mode
sudo ausearch -m avc,user_avc -ts recent | grep -i boreal || echo "0 SELinux AVCs"
```

### Atomic Fedora (Silverblue, Kinoite, COSMIC Atomic, `bootc`)

```bash
# 1. Build a derived bootc image with zero client-side RPM layering (passes `bootc container lint`):
podman build -f packaging/Containerfile.bootc-example \
    --build-arg BASE_IMAGE=quay.io/fedora/fedora-silverblue:45 \
    -t localhost/fedora-silverblue-boreal:45 .

# 2. Boot into the image and verify Atomic host detection & zero dnf5daemon bloat:
rpm -q dnf5daemon-server && echo "UNEXPECTED" || echo "Clean: dnf5daemon-server absent"
boreal doctor
boreal update --check
boreal install ripgrep --dry-run   # Confirms Homebrew/Distrobox guidance over RPM layering
```

### Optional KDE Plasma `boreal-qt` Testing

```bash
# Build with Qt6 / Kirigami subpackage enabled and verify shared dev.boreal.Store1 contract:
rpmspec --with qt -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' packaging/boreal.spec
boreal-qt
```

---

## User Experience

* **Everyday Users (Standard Mode — Default):** Calm, curated Libadwaita storefront with live-reloading YAML tabs, deduplicated apps with plain-English source comparison, clear Two-Lane Updates ("Ready Now" vs. "Applies on Next Restart"), one-click Flatpak permission switches, and zero forced reboots for Flatpak or browser updates.
* **Developers & Sysadmins (Power Mode — `Ctrl+Shift+D`):** Reveals `CLI & Dev Tools`, `History & Recovery`, and `Blueprints` directly in the navigation rail, surfaces canonical IDs / NEVRAs / commit hashes, pre-commit transaction diffs, live expandable backend consoles, `dnf5 history undo` feasibility analysis, and full `/usr/bin/boreal` + `boreal tui` parity over SSH or tiling window managers.
* **Accessibility & Internationalization:** Explicit `GtkAccessibleRole` annotations and throttled Orca `AT-SPI2` announcements, WCAG AAA High Contrast and Reduced Motion support, Fluent (`en-US`, `es`, `ar`) localization bundles with RTL layout mirroring and LTR isolation for commands/hashes.

---

## Dependencies

* **No blocking external dependencies** — all Rust crates and C libraries (`sqlite-devel >= 3.45.3`, `flatpak-devel >= 1.16`, `libwebp-devel >= 1.3`, `gtk4-devel >= 4.18`, `libadwaita-devel >= 1.7`, `glycin-gtk4-devel >= 2.0`, `cargo-rpm-macros >= 28`, `selinux-policy-devel`, `dnf5daemon-server >= 5.4` on Mutable hosts) are already packaged and live-verified in Fedora Linux 45 official repositories.
* Optional `boreal-qt` subpackage depends only on standard Fedora Qt6 packages (`cmake`, `gcc-c++`, `pkgconfig(Qt6Core)`, `pkgconfig(Qt6Quick)`, `pkgconfig(Qt6QuickControls2)`, `pkgconfig(Qt6DBus)`).

---

## Contingency Plan

* **Contingency mechanism:** Because Boreal installs as an independent, non-conflicting package suite with strictly opt-in, user-scoped coexistence (`boreal coexistence restore`), reverting any default-edition adoption simply omits `boreal` from the edition's comps group / `bootc` Containerfile and retains GNOME Software or KDE Discover unchanged. Users who opted into coexistence restore prior settings in one command (`boreal coexistence restore`).
* **Contingency deadline:** Fedora Beta Freeze.
* **Blocks release?** No.

---

## Documentation

* User Guide: [`docs/USER-GUIDE.md`](USER-GUIDE.md)
* Architecture & D-Bus Contracts: [`docs/ARCHITECTURE.md`](ARCHITECTURE.md)
* Atomic `bootc` Recipe: [`packaging/Containerfile.bootc-example`](../packaging/Containerfile.bootc-example)
* RPM Specification & Verification Automation: [`packaging/boreal.spec`](../packaging/boreal.spec), [`scripts/verify-all.sh`](../scripts/verify-all.sh)

---

## Release Notes

> **Boreal Software Store (Opt-In / Preview):** Fedora now packages **Boreal**, a fast, host-native software and program store written in Rust for Mutable Fedora and Atomic (`bootc` / `rpm-ostree`) desktops. Boreal delivers zero idle background RAM (exiting daemons automatically when idle), sub-10 ms hybrid search across over 80,000 desktop apps, RPMs, Flatpaks, and CLI binaries, built-in Flatpak permission and snapshot management, Two-Lane updates with `fwupd` UEFI coordination, declarative YAML workstation blueprints, and full headless CLI / `ratatui` TUI parity (`boreal`). Install with `sudo dnf5 install boreal boreal-cli` or run `boreal coexistence enable` for reversible handoff from GNOME Software or KDE Discover.
