<div align="center">

<img src="packaging/desktop/icons/dev.boreal.Store.svg" width="96" height="96" alt="Boreal logo" />

# Boreal

**A fast, thoughtful app store for Fedora Linux.**

Browse Flatpaks, native Fedora apps, fonts, add-ons, and terminal tools in one calm interface — with instant search, built-in sandbox permissions, safe updates, and zero background bloat when closed.

[![Release](https://img.shields.io/badge/release-v0.3.0-FF7055?style=flat-square)](https://github.com/Jrixalo/boreal/releases/tag/v0.3.0)
[![Fedora 45+](https://img.shields.io/badge/Fedora-45%2B-51A2DA?style=flat-square&logo=fedora&logoColor=white)](https://fedoraproject.org/)
[![GTK4 & Libadwaita](https://img.shields.io/badge/UI-GTK4%20%C2%B7%20Libadwaita-4A86CF?style=flat-square)](https://gtk.org/)
[![Built in Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-3FB950?style=flat-square)](LICENSE)

[Why Boreal](#-why-boreal) · [Screenshots](#-screenshots) · [Features](#-everything-in-one-place) · [Quick Install](#-install-on-fedora) · [What's New](#-whats-new-in-v030) · [Documentation](#-documentation)

<br />

<img src="docs/screenshots/explore-dark.png" width="92%" alt="Boreal Explore view in Frosted Espresso Dark theme" />

<sub><i>Explore curated Fedora Picks, Flatpaks, and native RPM applications — styled in <b>Frosted Espresso</b>.</i></sub>

</div>

---

## ✨ Why Boreal?

Most Linux app stores either feel sluggish, keep heavy processes running in the background after you close them, or scatter basic tasks across three or four separate utilities. **Boreal** brings it all together without getting in your way:

- **0 MiB when closed** — Boreal opens fast from a local indexed catalog and exits cleanly when you close the window. Its helper services wake only when needed and shut down automatically when idle.
- **Flatpaks, Fedora RPMs & local files together** — Install verified Flathub apps, native Fedora packages, fonts, extensions, `.rpm`, `.flatpak`, `.flatpakref`, or `.AppImage` downloads from one place.
- **Safer, calmer updates** — Regular app updates install right away without forcing a restart. System libraries, drivers, and firmware updates wait neatly for reboot with clear safety checks for split `/boot` and Btrfs setups.
- **Instant search that stays relevant** — Press `Ctrl+K` for sub-10 ms search across desktop apps and command-line tools, with typo tolerance that filters out unrelated noise.
- **Warm Light & Dark themes** — Built from the ground up with **Frosted Espresso** (Dark) and **Warm Paper** (Light) palettes that adapt seamlessly to your desktop.
- **AI Tools built in** — A curated AI hub for ChatGPT, Google Antigravity, private local chat assistants, and open-source AI coding agents, with official vendor download links and Boreal's verified installer.

---

## 🎨 Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/categories-dark.png" alt="Boreal Categories view in Frosted Espresso Dark" /><br />
      <sub><b>Browse by Category — Frosted Espresso (Dark)</b></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/categories-light.png" alt="Boreal Categories view in Warm Paper Light" /><br />
      <sub><b>Browse by Category — Warm Paper (Light)</b></sub>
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
      <img src="docs/screenshots/detail-light.png" alt="Application detail view in Warm Paper Light" /><br />
      <sub><b>App Detail — Warm Paper (Light)</b></sub>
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

---

## 🚀 Install on Fedora

Choose the option that fits you — **no build tools required** for the release installs.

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
./install.sh --version v0.3.0
./install.sh --bundle ./boreal-0.3.0-linux-x86_64.tar.gz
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

## 🎉 What's New in v0.3.0

See the full release notes in [CHANGELOG.md](CHANGELOG.md). Highlights of **v0.3.0**:

- **AI Tools Hub:** A curated Explore tab featuring **ChatGPT**, **Google Antigravity**, local AI chat assistants, and open-source AI coding agents with one-click Flathub installs and curated Fedora CLI tools.
- **Official Vendor Downloads:** ChatGPT downloads OpenAI's official Fedora RPM and opens Boreal's verified Sideload Inspector; Google Antigravity opens Google's official downloads or copies the official CLI installer command — always clearly labeled as official vendor/proprietary software.
- **Smarter AI Search:** Typing `chatgpt`, `openai`, `codex`, `antigravity`, or `google` in the store search shows official vendor cards alongside catalog results.
- **Easier Installs & Fixes:** One-command release installer with checksum verification, downloadable RPMs/SRPM, working desktop **Updates** and **Installed** actions, and user-scoped data discovery fixes.

---

## 📚 Documentation

* **[CHANGELOG.md](CHANGELOG.md)** — Release history and upgrade highlights.
* **[User Guide](docs/USER-GUIDE.md)** — Keyboard shortcuts, search operators, Flatpak permissions/snapshots, blueprints, and Atomic (`Silverblue` / `Kinoite` / `bootc`) workflows.
* **[Architecture Guide](docs/ARCHITECTURE.md)** — Multi-crate design, D-Bus services, SQLite catalog swap, and 4-stage hybrid search.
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

## 📄 License & Credits

* Licensed under the **GNU General Public License v3.0 or later ([`GPL-3.0-or-later`](LICENSE))**.
* AppStream metadata ([`dev.boreal.Store.metainfo.xml`](packaging/desktop/dev.boreal.Store.metainfo.xml)) is licensed under `CC0-1.0`.
* UI styling follows the **Jrixalo Design System v2.0.1** (*Frosted Espresso* Dark & *Warm Paper* Light).
