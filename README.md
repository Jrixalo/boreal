<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
<div align="center">

<img src="packaging/desktop/icons/dev.boreal.Store.svg" width="96" height="96" alt="Boreal logo" />

# Boreal™

**A fast, thoughtful app store for Fedora Linux.**

Browse Flatpaks, native Fedora apps, fonts, add-ons, and terminal tools in one calm interface — with instant search, built-in sandbox permissions, safe updates, and zero background bloat when closed.

[![Release](https://img.shields.io/badge/release-v0.3.6-FF7055?style=flat-square)](https://github.com/Jrixalo/boreal/releases/tag/v0.3.6)
[![Fedora 45+](https://img.shields.io/badge/Fedora-45%2B-51A2DA?style=flat-square&logo=fedora&logoColor=white)](https://fedoraproject.org/)
[![GTK4 & Libadwaita](https://img.shields.io/badge/UI-GTK4%20%C2%B7%20Libadwaita-4A86CF?style=flat-square)](https://gtk.org/)
[![Built in Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-3FB950?style=flat-square)](LICENSE)

[Why Boreal](#-why-boreal) · [Screenshots](#-screenshots) · [Features](#-everything-in-one-place) · [Quick Install](#-install-on-fedora) · [What's New](#-whats-new-in-v036) · [Documentation](#-documentation)

<br />

<img src="docs/screenshots/explore-dark.png" width="92%" alt="Boreal Explore view in the flat JX Dark theme" />

<sub><i>Explore curated Fedora Picks, Flatpaks, and native RPM applications — styled in the flat <b>JX Dark</b> palette.</i></sub>

</div>

---

## ✨ Why Boreal?

Most Linux app stores either feel sluggish, keep heavy processes running in the background after you close them, or scatter basic tasks across three or four separate utilities. **Boreal** brings it all together without getting in your way:

- **0 MiB when closed** — Boreal opens fast from a local indexed catalog and exits cleanly when you close the window. Its helper services wake only when needed and shut down automatically when idle.
- **Flatpaks, Fedora RPMs & local files together** — Install verified Flathub apps, native Fedora packages, fonts, extensions, `.rpm`, `.flatpak`, `.flatpakref`, or `.AppImage` downloads from one place.
- **Safer, calmer updates** — Regular app updates install right away without forcing a restart. System libraries, drivers, and firmware updates wait neatly for reboot with clear safety checks for split `/boot` and Btrfs setups.
- **Instant search that stays relevant** — Press `Ctrl+K` for sub-10 ms search across desktop apps and command-line tools, with typo tolerance that filters out unrelated noise.
- **Flat Light & Dark themes** — Built on the **Jrixalo Design System JX** palette: **JX Dark (Coral & Cream)** and **JX Light (Warm Paper)**, with flat surfaces, crisp borders, and no glow or shadow effects.
- **AI Tools built in** — A curated AI hub for ChatGPT, Google Antigravity, private local chat assistants, and open-source AI coding agents, with official vendor download links and Boreal's verified installer.

---

## 🎨 Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/categories-dark.png" alt="Boreal Categories view in JX Dark" /><br />
      <sub><b>Browse by Category — JX Dark (Coral &amp; Cream)</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/categories-light.png" alt="Boreal Categories view in JX Light" /><br />
      <sub><b>Browse by Category — JX Light (Warm Paper)</b></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/category-games-dark.png" alt="Games category drill-down with sorting and filtering" /><br />
      <sub><b>Focused Category Drill-Down & Sorting</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/detail-dark.png" alt="Application details with Trust & Compatibility cards" /><br />
      <sub><b>Clear Provenance, Sandbox & License Info</b></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/ai-tools-dark.png" alt="Boreal AI Tools hub with ChatGPT and Google Antigravity vendor cards" /><br />
      <sub><b>AI Tools Hub — Official Vendor Apps & Local Assistants</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/vendor-chatgpt-dark.png" alt="ChatGPT official vendor download dialog" /><br />
      <sub><b>ChatGPT — One-Click Official RPM Install</b></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/legal-overview-dark.png" alt="Boreal Legal & Privacy centre overview with navigation sections" /><br />
      <sub><b>Legal &amp; Privacy Centre — Native Offline Documents</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/welcome-dark.png" alt="Welcome to Boreal first-launch screen" /><br />
      <sub><b>First-Launch Welcome — Once Per Profile, No Forced Acceptance</b></sub>
    </td>
  </tr>
</table>

<details>
<summary><b>More screenshots:</b> Light mode details, Two-Lane Updates, Preferences & More Categories</summary>
<br />

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/categories-more-dark.png" alt="System, Science, Education, Fonts, and Add-ons categories" /><br />
      <sub><b>System, Knowledge, Fonts & Extensions</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/detail-light.png" alt="Application detail view in JX Light" /><br />
      <sub><b>App Detail — JX Light (Warm Paper)</b></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/updates-dark.png" alt="Two-Lane Updates view" /><br />
      <sub><b>Two-Lane Updates — Live Apps vs. Reboot Updates</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/preferences-dark.png" alt="Boreal Preferences dialog" /><br />
      <sub><b>Clean Preferences & Theme Controls</b></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/legal-privacy-dark.png" alt="Boreal Privacy Policy page with in-document search" /><br />
      <sub><b>Privacy Policy — Search Within Document, Copy & Source Link</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/legal-data-dark.png" alt="Boreal Data Management page with live local storage usage" /><br />
      <sub><b>Data Management — Live Storage Sizes &amp; Safe Cleanup</b></sub>
    </td>
  </tr>
</table>

</details>

---

## 🧩 Everything in One Place

| Everyday Needs | What Boreal Gives You |
|---|---|
| **Explore & Categories** | Curated collections (**Featured**, **Fedora Picks**, **Creative Studio**, **Privacy & Security**) plus 11 category buckets with live previews and `Popular` / `A–Z` / `Installed First` sorting. |
| **App Permissions & Backups** | Built-in **Flatpak permissions toggles**, **CoW/Btrfs app data snapshots** before upgrades or uninstalls, clean **Uninstall + residual data removal**, and **commit rollbacks**. |
| **Source Switching** | Move apps cleanly between Fedora Flatpak and Flathub without losing your user data or breaking overrides. |
| **Storage Doctor** | Spot unused Flatpak runtimes, orphaned `~/.var/app` folders, disk cache size, and OS rollback readiness (including split `/boot` guardrails) in one glance. |
| **Two-Lane Updates** | App updates run live; core OS, driver, and firmware updates stage cleanly with optional update pinning, version skipping, or soak delays. |
| **Optional Power Mode (`Ctrl+Shift+D`)** | Keeps everyday browsing calm by default, and unfolds **CLI & Dev Tools** (`dnf5`, Homebrew, Distrobox, `mise`), **History & Recovery**, and **Workstation Blueprints** (`YAML` export/apply) whenever you want them. |
| **AI Tools Hub** | Discover and install local AI chat assistants and coding agents, grab the official ChatGPT RPM through Boreal's verified installer, or open Google Antigravity's official downloads. |
| **Legal & Privacy Centre** | Offline native centre with Privacy Policy, Terms, GPL licence, Third-Party Licence Explorer, warranty disclaimers, trademarks, security reporting, data management and sanitised diagnostics. No telemetry, analytics, advertising or accounts. |

---

## 🚀 Install on Fedora

Choose the option that fits you — **no build tools required** for the release installs. The user install also works on non-Fedora Linux distributions for the Flatpak-centric workflow; see [Linux (non-Fedora) support](#linux-non-fedora-support) below.

### Option A — One-command user install (recommended)

Installs Boreal into your user account (`~/.local`) from the latest GitHub release. No root and no system-wide changes:

```bash
curl -fsSL https://github.com/Jrixalo/boreal/releases/latest/download/install.sh | bash
```

The installer downloads the prebuilt bundle, verifies its SHA-256 checksum, installs the desktop entry, user systemd units, D-Bus activation, and curated data, then prints the two commands to run:

```bash
export PATH="$HOME/.local/bin:$PATH"   # if ~/.local/bin is not already in PATH
boreal sync
boreal-gui
```

Non-interactive options are also supported:

```bash
./install.sh --prefix /custom/prefix
./install.sh --version v0.3.6
./install.sh --bundle ./boreal-0.3.6-linux-x86_64.tar.gz
```

To keep your catalog refreshed automatically in the background (lightweight and battery-aware):

```bash
systemctl --user enable --now boreal-sync.timer
```

Cleanly remove the user installation (personal app snapshots and Flatpak data are preserved):

```bash
curl -fsSL https://github.com/Jrixalo/boreal/releases/latest/download/install.sh | bash -s -- --uninstall
```

### Option B — System RPMs (Fedora 45, recommended for Atomic / full helper support)

Download the RPM set from the [latest GitHub release](https://github.com/Jrixalo/boreal/releases/latest) and install it with DNF:

```bash
sudo dnf install ./boreal-*.rpm
```

The RPM set includes the user storefront, the zero-GTK CLI/TUI, the on-demand `boreald` session daemon, curated data/locales, and the privileged `boreal-helper` (Polkit + SELinux policy). The optional `boreal-qt` KDE Plasma subpackage can be built with `rpmbuild --with qt`.

### Option C — Build from source

```bash
sudo dnf install git make gcc clang mold rust cargo gtk4-devel libadwaita-devel
git clone https://github.com/Jrixalo/boreal.git
cd boreal
make -f packaging/Makefile release install-user
boreal sync && boreal-gui
```

### Linux (non-Fedora) support

The user-install tarball (`boreal-*-linux-x86_64.tar.gz`) and `install.sh` are cross-distro x86_64 installs built for the Flatpak-centric workflow. The system RPM package set targets Fedora 45 only.

| Works on non-Fedora (when the tools are present) | Fedora-only / unavailable |
|---|---|
| **Flatpak** — search, install, updates, and permissions via Flathub | **RPM / dnf5 backend** — `boreal install --source rpm` / `--source fedora`, dnf5 history and updates, offline upgrades |
| **fwupd** — firmware checks and updates if fwupd is installed | **Atomic OS** — rpm-ostree / bootc deployments and rollback |
| **AppImage** — sideloading with FUSE | **Privileged helpers** — `boreal-helper` and SELinux policy paths |
| **CLI** — search, index, trust, doctor | |
| **DevTools backends** — Homebrew, Distrobox, Toolbox, mise if installed separately | |

On non-Fedora hosts, `boreal doctor` reports `Unsupported (non-Fedora host)` and explains what is unavailable, while Flatpak, fwupd, AppImage, and the other installed backends keep working.

### Keyboard Shortcuts & Terminal Use

- Press **`Ctrl+K`** to search apps or CLI commands right away (`rg`, `ffmpeg`, `firefox`, `chatgpt`, etc.)
- Press **`Ctrl+Shift+D`** to toggle **Standard** vs **Power Mode**
- Prefer the terminal or SSH? Boreal ships a fast **zero-GTK CLI & TUI**:

```bash
boreal search "video editor"     # Sub-10 ms search from terminal
boreal doctor                    # Check Fedora health, backends & cleanup opportunities
boreal tui                       # Full interactive terminal storefront
```

---

## 🎉 What's New in v0.3.6

See the full release notes in [CHANGELOG.md](CHANGELOG.md). Highlights of **v0.3.6**:

- **Legal & Privacy Centre:** Settings → Legal & Privacy, the application menu, About Boreal and the first-launch welcome all open a native centre with Overview, Privacy Policy, Terms of Use, the GPL licence, an offline Third-Party Licence Explorer, Warranty & Disclaimers, Copyright & Trademarks, Security & Reporting, Data Management and Diagnostics & Export.
- **Privacy by Default:** No telemetry, analytics, advertising or accounts; diagnostics are sanitised before preview, copy or save (usernames, home paths, hostnames, IP/MAC addresses, serials, IDs, tokens, cookies, credentials and sensitive query parameters are redacted) and never uploaded. See [PRIVACY.md](PRIVACY.md), [TERMS.md](TERMS.md), [DISCLAIMER.md](DISCLAIMER.md) and the source-level [data-flow audit](docs/DATA-FLOW-AUDIT.md).
- **Transparency & Safety:** First-launch welcome shown once per profile (existing profiles are not interrupted), contextual notices for unverified apps, sideloaded packages, third-party repositories, privileged operations, firmware updates, migrations, removal and external websites.
- **Data Management:** Live local storage usage (catalogue, icon/screenshot caches, downloads, transaction history, snapshots, config), open-folder actions, confirmed safe cache/history cleanup, preference reset and welcome replay.
- **Offline CLI:** `boreal legal [privacy|terms|disclaimer|trademarks|license|security]`, `boreal license`, `boreal licenses [--search] [--license] [--kind] [--show] [--json]` and `boreal privacy status` work with zero GTK and no daemon.
- **Licence Explorer:** Searchable, filterable, keyboard-navigable offline explorer of 383 bundled dependency and 7 system-library licences with deduplicated licence texts, attribution, SPDX expressions and verified upstream links.
- **Includes v0.3.5:** migrate validation, history/undo IDs, honest storage accounting, clean pipes, install validation and host-aware GUI chrome.

---

## 📚 Documentation

* **[CHANGELOG.md](CHANGELOG.md)** — Release history and upgrade highlights.
* **[User Guide](docs/USER-GUIDE.md)** — Keyboard shortcuts, search operators, Flatpak permissions/snapshots, blueprints, and Atomic (`Silverblue` / `Kinoite` / `bootc`) workflows.
* **[Architecture Guide](docs/ARCHITECTURE.md)** — Multi-crate design, D-Bus services, SQLite catalog swap, and 4-stage hybrid search.
* **[Privacy Policy](PRIVACY.md)** · **[Terms of Use](TERMS.md)** · **[Warranty & Disclaimers](DISCLAIMER.md)** · **[Data-Flow Audit](docs/DATA-FLOW-AUDIT.md)** — What Boreal processes locally, external connections, retention, legal notices and source-level data flows.
* **[Fedora Change Proposal](docs/FEDORA-CHANGE-PROPOSAL.md)** — Technical proposal, benchmarks, RPM subpackages, SELinux policy, and Fedora trademark compliance.

<details>
<summary><b>For Contributors, KDE Plasma Users & Fedora Packagers</b></summary>
<br />

- **KDE Plasma Qt6 / Kirigami companion (`boreal-qt`):**
  ```bash
  make -f packaging/Makefile qt
  ```
- **Fedora Atomic / `bootc` container builds:** Build Boreal directly into bootable OCI images without client-side layering using [`packaging/Containerfile.bootc-example`](packaging/Containerfile.bootc-example).
- **Local CI & RPM spec verification:** Run formatting, Clippy (`-D warnings`), full tests, zero-GTK CLI checks, `.desktop` / AppStream validation, Polkit/D-Bus XML checks, and RPM subpackage parsing:
  ```bash
  ./scripts/verify-all.sh
  ```
- **Build release assets:** Create the user-install bundle and checksum file locally:
  ```bash
  ./scripts/build-release-assets.sh
  ```
- **RPM build:** Build Fedora 45 release RPMs from a tagged source tarball with `rpmbuild -ba --with crates_io packaging/boreal.spec` (or add `--with qt` for the optional KDE/Qt subpackage). Default unvendored Fedora/Koji builds use the system Rust crate packages once those versions land in Fedora.

</details>

---

## 📄 License, Copyright & Credits

* Copyright © 2026 Jrixalo. Boreal is free software licensed under the **GNU General Public License v3.0 or later ([`GPL-3.0-or-later`](LICENSE))**; see [COPYRIGHT](COPYRIGHT).
* Boreal™ and Jrixalo™ branding, logos, and unofficial-distribution rules are covered separately in [TRADEMARK.md](TRADEMARK.md). Privacy, terms and warranty notices are in [PRIVACY.md](PRIVACY.md), [TERMS.md](TERMS.md) and [DISCLAIMER.md](DISCLAIMER.md); in-app text is available under **Settings → Legal & Privacy** and `boreal legal`.
* Contributions use GPL-3.0-or-later with DCO 1.1 sign-off — see [CONTRIBUTING.md](CONTRIBUTING.md). Security reports go through [SECURITY.md](SECURITY.md).
* Third-party Rust crates and system libraries retain their own licenses and attribution in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md); SPDX and dependency compliance is checked by `./scripts/check-license-compliance.py --check` (run in `./scripts/verify-all.sh`).
* Release provenance and integrity checks are documented in [docs/RELEASE-INTEGRITY.md](docs/RELEASE-INTEGRITY.md); the boundary for future independent proprietary runtimes is in [docs/RUNTIME-BOUNDARY.md](docs/RUNTIME-BOUNDARY.md).
* AppStream metadata ([`dev.boreal.Store.metainfo.xml`](packaging/desktop/dev.boreal.Store.metainfo.xml)) is licensed under `CC0-1.0`.
* UI styling follows the **Jrixalo Design System v2.0.1 (JX)**: flat surfaces, *Coral & Cream* dark and *Warm Paper* light palettes.
