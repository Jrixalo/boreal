<div align="center">

<img src="packaging/desktop/icons/dev.boreal.Store.svg" width="96" height="96" alt="Boreal logo" />

# Boreal

**A fast, thoughtful app store for Fedora Linux.**

Browse Flatpaks, native Fedora apps, fonts, add-ons, and terminal tools in one calm interface — with instant search, built-in sandbox permissions, safe updates, and zero background bloat when closed.

[![Release](https://img.shields.io/badge/release-v0.3.3-FF7055?style=flat-square)](https://github.com/Jrixalo/boreal/releases/tag/v0.3.3)
[![Fedora 45+](https://img.shields.io/badge/Fedora-45%2B-51A2DA?style=flat-square&logo=fedora&logoColor=white)](https://fedoraproject.org/)
[![GTK4 & Libadwaita](https://img.shields.io/badge/UI-GTK4%20%C2%B7%20Libadwaita-4A86CF?style=flat-square)](https://gtk.org/)
[![Built in Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-3FB950?style=flat-square)](LICENSE)

[Why Boreal](#-why-boreal) · [Screenshots](#-screenshots) · [Features](#-everything-in-one-place) · [Quick Install](#-install-on-fedora) · [What's New](#-whats-new-in-v033) · [Documentation](#-documentation)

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
./install.sh --version v0.3.3
./install.sh --bundle ./boreal-0.3.3-linux-x86_64.tar.gz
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

## 🎉 What's New in v0.3.3

See the full release notes in [CHANGELOG.md](CHANGELOG.md). Highlights of **v0.3.3**:

- **Honest Non-Fedora Host Detection:** `boreal doctor` reports `Unsupported (non-Fedora host)` instead of claiming `MutableFedora`; CLI, TUI, GUI, blueprints, and daemon paths no longer route non-Fedora systems into RPM or Atomic workflows.
- **Clear RPM Backend Errors:** dnf5 operations and `sudo dnf5` fallbacks explain when dnf5daemon or dnf5 is missing instead of surfacing raw D-Bus or spawn errors.
- **Smarter Search Filters:** `--source` now works on browse queries and accepts the SOURCES labels (`flathub`, `fedora-oci`, `flatpak`, `fedora-rpm`, `3p-rpm`, `brew`, `distrobox`, `appimage`) plus `rpm`; anti-feature, sandbox, and Wayland browse filters now fill full result pages.
- **Honest Curated CLI Provenance:** overlay-only CLI entries use the `cli-overlay` origin with unverified curated metadata instead of claiming Fedora Koji/GPG verification.
- **Consistent Installed Counts:** `status`, `search --installed`, and the GUI Installed view now agree by excluding runtimes and libraries from the default installed count (`--include-libraries` expands it).
- **Reliable Pin, Sync & Info Output:** `boreal pin` resolves the real installed EVR/Flatpak commit, delegated `boreal sync` reports real installed Flatpak counts, and `boreal info` lists each binary only once when an app has multiple package sources.
- **User-Install Sync Fix:** user installs correctly locate `boreal-sync` in `$PREFIX/libexec/boreal/` and include a `$PREFIX/bin/boreal-sync` symlink.
- **Non-Fedora Support Guide:** README and User Guide explain which features work on non-Fedora Linux (Flatpak, fwupd, AppImage, CLI, optional DevTools) and which are Fedora-only (RPM/dnf5, Atomic OS, SELinux helper).
- **Includes v0.3.2:** custom ChatGPT and Google Antigravity icons, flat JX styling polish, and refreshed documentation.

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
* UI styling follows the **Jrixalo Design System v2.0.1 (JX)**: flat surfaces, *Coral & Cream* dark and *Warm Paper* light palettes.
