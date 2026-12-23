<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boreal User Guide

**Boreal** is a fast, native app and program store for **Fedora Linux 45+** covering graphical applications, 76,000+ RPM and CLI developer tools, Flatpak sandboxes, firmware updates, AppImages, and Atomic (`bootc` / `rpm-ostree`) deployments — with **0 MiB idle background RAM** once closed.

---

## 1. Getting Started

### Installing Boreal

There are two easy installation paths:

**One-command user install (no root, recommended for most people):**

```bash
curl -fsSL https://github.com/Jrixalo/boreal/releases/latest/download/install.sh | bash
export PATH="$HOME/.local/bin:$PATH"   # if ~/.local/bin is not already in PATH
boreal sync
boreal-gui
```

This downloads the latest prebuilt release bundle, verifies its SHA-256 checksum, and installs Boreal into `~/.local`. It can also install a specific version (`--version v0.3.7`), a custom prefix (`--prefix DIR`), or a manually downloaded tarball (`--bundle PATH`). Remove it cleanly with:

```bash
curl -fsSL https://github.com/Jrixalo/boreal/releases/latest/download/install.sh | bash -s -- --uninstall
```

**System RPM install (Fedora 45, recommended for Atomic systems and full privileged helper support):**

Download the RPM set from the [GitHub release page](https://github.com/Jrixalo/boreal/releases/latest) and run:

```bash
sudo dnf install ./boreal-*.rpm
```

The RPM set includes the GTK4 storefront, zero-GTK CLI/TUI, `boreald` session daemon, curated data/locales, and privileged `boreal-helper` with SELinux policy. The optional `boreal-qt` KDE Plasma subpackage can be built with `rpmbuild --with qt`.

### Linux (non-Fedora) hosts

The tarball and `install.sh` are cross-distro x86_64 installs for the Flatpak-centric workflow, so Boreal's GUI, CLI, and sync run on non-Fedora Linux distributions with the required tools. The system RPM package set is Fedora 45 only.

| Works on non-Fedora (when the tools are present) | Fedora-only / unavailable |
|---|---|
| **Flatpak** — search, install, updates, and permissions via Flathub | **RPM / dnf5 backend** — `boreal install --source rpm` / `--source fedora`, dnf5 history and updates, offline upgrades |
| **fwupd** — firmware checks and updates if fwupd is installed | **Atomic OS** — rpm-ostree / bootc deployments and rollback |
| **AppImage** — sideloading with FUSE | **Privileged helpers** — `boreal-helper` and SELinux policy paths |
| **CLI** — search, index, trust, doctor | |
| **DevTools backends** — Homebrew, Distrobox, Toolbox, mise if installed separately | |

On non-Fedora hosts, `boreal doctor` reports `Unsupported (non-Fedora host)` and explains what is unavailable, while Flatpak, fwupd, AppImage, and the other installed backends keep working.

### Interfaces

Boreal gives you three synchronized interfaces backed by the exact same catalog and `boreald` session daemon:

| Interface | Command | Best For |
|---|---|---|
| **GTK4 / Libadwaita GUI** | `boreal-gui` | Everyday browsing, 5-tab app lifecycle management, Two-Lane updates, Sideload Inspector. |
| **Headless CLI** | `boreal <subcommand>` | Scripting, fast searches (`--json`/`--yaml`), SSH sessions, Rofi/Fuzzel/Waybar integration. |
| **Interactive Terminal UI** | `boreal tui` | Full keyboard-driven 7-tab store inside any terminal (zero GTK/Wayland dependencies). |
| **Qt6 / Kirigami GUI** *(optional)* | `boreal-qt` | Native KDE Plasma Breeze & server-side window decorations (`boreal-qt` subpackage). |

### First-Time Sync

After installing Boreal, populate your local catalog once (subsequent refreshes run automatically via `boreal-sync.timer`):

```bash
boreal sync
boreal doctor
boreal-gui
```

### GitHub repository sources

Boreal can keep GitHub repositories as named software sources alongside Flatpak remotes and DNF5 repositories:

- Fresh profiles start with **130 bundled curated GitHub repositories** across Developer Tools, Media & Graphics, AI & Local Models, Security & Privacy, Backup & Sync, System & Networking, and Productivity & Office (from `data/github-sources.json`). Each row shows its canonical `owner/repo`, HTTPS URL and category, an enabled/disabled switch, a button to open the repository on GitHub (with destination confirmation) and a remove action.
- To add your own, open **Preferences → Sources → GitHub Repositories** and choose **Add GitHub Repo…**. Enter either `owner/repo` (for example `Jrixalo/boreal`) or a GitHub URL (`https://github.com/owner/repo`, with optional `.git`, trailing slash, or repository sub-page). Invalid or non-GitHub URLs are rejected, duplicates (including bundled curated entries) are detected case-insensitively, and the dialog previews the canonical URL before adding.
- Sources are stored locally in `~/.config/boreal/github-repos.json`; the bundled curated list is used until your first add, remove or toggle, after which the resulting list is persisted. Changes persist across restarts.
- The same source list is available from the offline CLI:

```bash
boreal github add owner/repo
boreal github add https://github.com/owner/repo
boreal github list
boreal github disable owner/repo
boreal github enable owner/repo
boreal github remove owner/repo
```

`boreal github list --json` emits the configured sources for scripts. Adding, listing, toggling and removing sources performs no network requests; opening a repository on GitHub only happens when you confirm the external destination in the GUI.

---

## 2. Standard Mode vs. Power / Developer Mode

Boreal uses **progressive disclosure** so the interface stays calm by default without hiding power-user tools:

* **Standard Mode (Default):** Shows `Explore`, `Installed`, `Updates`, and `Storage` in the primary rail, keeping the experience approachable and uncluttered.
* **Power / Developer Mode (`Ctrl+Shift+D`):** Promotes **`CLI & Dev Tools`**, **`History & Recovery`**, and **`Blueprints`** directly into the primary navigation rail, reveals canonical IDs, commit hashes, NEVRAs, and raw Flatpak override flags, and expands pre-commit Transaction Diffs by default.

Even in Standard Mode, global search (`Ctrl+K`) always finds CLI binaries (`rg` → `ripgrep`), and you can expand any Transaction Diff or Live Console in one click.

### GUI Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+K` | Focus global hybrid search (`<10 ms` as-you-type) |
| `Ctrl+Shift+D` | Toggle **Standard Mode** ↔ **Power / Developer Mode** |
| `Ctrl+Shift+Q` | Toggle collapsible bottom **Activity Queue & Live Console** |
| `Ctrl+R` | Trigger incremental catalog refresh |
| `F9` | Collapse / expand left navigation rail |
| `Alt+1` … `Alt+7` | Jump directly between navigation views |
| `Alt+←` | Navigate back in the detail stack |

### Search Operators & Launcher Integrations

Type operators directly in `Ctrl+K` or `boreal search`:

* `bin:rg` — Search `/usr/bin/*` binaries provided by RPMs or CLI overlays
* `flatpak:video` / `rpm:rust` — Filter by packaging backend
* `installed:firefox` — Search only installed software
* `verified:obs` — Restrict to verified publishers / official Fedora builds
* `cat:Development` — Filter by AppStream category
* `cve:CVE-2026-...` — Match security advisories

`boreal search --source <value>` accepts either raw package origins (e.g. `flathub`, `fedora`, `extra`, `cli-overlay`) or the labels shown in the `SOURCES` column (`flathub`, `fedora-oci`, `flatpak`, `fedora-rpm`, `3p-rpm`, `brew`, `distrobox`, `appimage`), plus `rpm` for all RPM-backed apps. Matching is case-insensitive and treats spaces and underscores as hyphens, so `3P-RPM` and `Fedora RPM` work too.

Boreal also integrates with desktop launchers:

* **GNOME Shell:** Native `SearchProvider2` (`dev.boreal.Store-search-provider.ini`)
* **KDE Plasma:** Native `KRunner1` D-Bus plugin (`boreal-krunner.desktop`)
* **COSMIC:** Built-in `pop-launcher` plugin (prefix queries with `store `, `boreal `, or `pkg `)
* **Sway / Hyprland / Waybar:**

```bash
boreal search --format=fuzzel "editor"
boreal search --format=rofi "browser"
boreal status --waybar-json
```

### AI Tools & Official Vendor Downloads

The **AI Tools** tab in Explore gathers AI apps in one friendly place:

* **Official vendor downloads** — Cards for **ChatGPT** (OpenAI) and **Google Antigravity** (Google). These are proprietary apps not packaged in Fedora or Flathub, so Boreal clearly labels them as official vendor downloads and links only to the vendor's own HTTPS servers.
  * **ChatGPT:** Choose **Download & Install** to download OpenAI's official Fedora `.rpm`, review its signature and scripts in Boreal's Sideload Inspector, and install it through the normal Polkit-authenticated flow.
  * **Google Antigravity:** Choose **Open** for Google's official `.tar.gz` downloads or **Copy** for the official CLI installer command. Boreal never bundles or runs vendor scripts automatically.
* **AI Chat & Local Assistants** — One-click Flathub installs such as Jan, LM Studio, Alpaca, GPT4All, ChatQT, KAIChat, Reins, and Moose.
* **AI Coding & Agent Tools** — OpenCode plus curated Fedora CLI tools: Goose, Ollama, LLM, llama.cpp, and RamaLama. Search `chatgpt`, `openai`, `codex`, `antigravity`, or `google` in `Ctrl+K` to jump straight to the vendor cards.

> Third-party names and trademarks belong to their respective owners. Boreal is not affiliated with OpenAI or Google and never redistributes their software.

---

## 3. Two-Lane Updates & Safe Reboots

Boreal splits pending software updates into two honest lanes so routine app updates never force unnecessary restarts and system updates never cause partial-upgrade library skew:

* **Lane 1 — Ready Now (Zero Reboot):**
  * Flatpak apps, runtimes, and extensions; Managed AppImages; Homebrew formulae; Distrobox environments; live-flashable USB/peripheral `fwupd` updates.
  * On Mutable Fedora, Boreal activates a **Whole-Batch Live RPM Fast Path** *only* when the entire pending RPM batch contains zero core-OS packages (`kernel*`, `glibc`, `systemd`, `mesa`, `selinux-policy`, compositors, etc.), zero active shared libraries, and no offline transaction is already staged.
* **Lane 2 — System, Drivers & Firmware (Applies on Next Restart):**
  * All pending RPM updates as **one atomic `dnf5 offline` transaction** whenever any package touches core OS components or shared libraries.
  * UEFI / EC firmware capsules via `fwupd` — accompanied by an AC-power check and a **TPM2 / LUKS Recovery Key Checklist** whenever disk encryption is detected. When both a UEFI capsule and `dnf5 offline` update are pending, Boreal coordinates a safe 2-step boot sequence so firmware flashes cleanly before the offline RPM transaction runs.
  * Atomic `bootc` / `rpm-ostree` OS image deployments.

### Controlling Update Cadence

```bash
boreal update --check                  # Exit 10 if updates exist, 11 if reboot required
boreal update --lane=instant --diff    # Preview Lane 1 live updates
boreal update --cve-only               # Prioritize security advisories
boreal pin org.mozilla.firefox         # Hold current version
boreal skip com.obsproject.Studio 31.1 # Skip a specific release
boreal soak org.gimp.GIMP 7            # Wait 7 days before non-security updates (CVEs exempt)
boreal unpin org.mozilla.firefox       # Clear pin / skip / soak rule
```

---

## 4. The Lifecycle Cockpit (Flatseal + Warehouse + Gear Lever Built In)

Opening any installed application opens Boreal's **5-Tab Lifecycle Cockpit**:

1. **Overview:** Launch (including discrete-GPU launch via `switcherooctl`), check runtime EOL health, inspect installed source provenance, verify/repair, or migrate sources.
2. **Permissions (Flatseal Replacement):**
   * Clearly separates **Dynamic Portals** (Camera, PipeWire Screen Cast, File Chooser — zero standing privilege) from **Static Sandbox Holes** (`home`, `host`, `network`, `x11`, `wayland`, `dri`).
   * Toggle permissions atomically via `~/.local/share/flatpak/overrides/<id>` or reset to defaults in one click.
   * For unsandboxed RPM/Homebrew/AppImage software, displays an honest **Unsandboxed Host Access** card with one-click alternatives.
   * CLI equivalent:
     ```bash
     boreal perms list com.obsproject.Studio
     boreal perms set com.obsproject.Studio --no-filesystem=home --filesystem=xdg-videos:rw
     boreal perms reset com.obsproject.Studio
     ```
     `perms set`/`perms reset` require an installed Flatpak app (even with `--dry-run`). For uninstalled Flatpaks, Boreal reads cached remote OSTree summary metadata so Trust, `--strict-sandbox`, and `--wayland` reflect the real manifest; apps without metadata report `Unknown` confinement instead of claiming Strict Sandbox.
3. **Storage & Data (Warehouse Replacement):**
   * Visual storage breakdown across app binary, `~/.var/app/<id>` data, cache, and shared runtimes.
   * **Instant CoW Snapshots:** Uses Btrfs `FICLONE` reflinks (instant, near-zero disk) or compressed `tar.zst` archives on ext4/XFS:
     ```bash
     boreal snapshot create com.obsproject.Studio --note "before plugin upgrade"
     boreal snapshot list com.obsproject.Studio
     boreal snapshot restore com.obsproject.Studio <snapshot-id>
     ```
   * **Clean Uninstall ("Zap"):** Explicitly lets you choose binary, cache, and personal settings (`--zap`, optionally paired with `--snapshot-first`).
   * **System Cleanup:** Reclaim unused Flatpak runtimes, orphaned `~/.var/app` leftovers, and Boreal media caches:
     ```bash
     boreal storage
     boreal clean --unused-runtimes --orphans --cache
     ```
4. **Versions & Rollback:**
   * Browse Flatpak OSTree commit history and roll back to a previous commit (`boreal rollback <id> --commit <hash>`).
   * Boreal automatically applies a tracked Flatpak mask (`state.db::auto_masks`) so routine updates will not silently re-upgrade over a rollback, while notifying you when a *newer* upstream fix lands.
5. **Source Migration & Sideloading (Gear Lever Replacement):**
   * **6-Phase Zero-Data-Loss Migration:** Switch an app from Fedora OCI Flatpak to Verified Flathub (even across ID/case mismatches like `org.mozilla.Firefox` → `org.mozilla.firefox`) with automatic pre-snapshot, runtime pre-caching, override sanitization, and 7-day revert retention:
     ```bash
     boreal migrate org.mozilla.Firefox --to flathub
     ```
   * **Sideload Inspector:** Double-click or pass any `.rpm`, `.flatpakref`, `.flatpak`, `.flatpakrepo`, or `.AppImage` to `boreal-gui` or `boreal sideload`:
     ```bash
     boreal sideload ./MyApp.AppImage --integrate --sha256 <expected-hex>
     ```
     For AppImages on Fedora 45 (which ships `fuse3` without legacy `libfuse.so.2`), Boreal inspects the ELF payload, probes FUSE compatibility, verifies optional SHA-256 digests, and safely extracts with symlink-escape protection when needed. For RPMs, missing `rpm` tooling produces an explicit warning instead of silent empty details; `--integrate` is AppImage-only and rejects RPMs with a clear error. `boreal install <local file>` also rejects file paths and directs you to `boreal sideload`.

---

## 5. Workstation Blueprints (`boreal-blueprint.yaml`)

Capture your workstation's apps, CLI tools, Flatpak permission overrides, and repository choices as deterministic, Git-friendly YAML:

```bash
# Export current workstation state
boreal blueprint export workstation.yaml --name "Fedora Dev Laptop"

# Audit drift between blueprint and current machine (exits 12 if drift detected)
boreal blueprint diff workstation.yaml

# Preview or converge workstation toward the blueprint
boreal --dry-run blueprint apply workstation.yaml
boreal blueprint apply workstation.yaml
```

Blueprint export writes the effective Flatpak permissions (manifest plus any user overrides) so export → diff roundtrips converge, excludes Flatpak runtimes/addons/libraries, and emits only genuine CLI tools with their actual backend (for example `homebrew` only when Homebrew is installed and used). Blueprints are portable between Mutable Fedora and Atomic Fedora: `cli_tools` map automatically to `dnf5` on Mutable hosts and to `homebrew` / `distrobox` on Atomic hosts. Remote `boreal://blueprint/<url>` links never disable SHA-256 checks, silently widen sandbox permissions, or apply changes without explicit drift review.

---

## 6. Atomic Fedora (`bootc` & `rpm-ostree`) Workflows

On any host where `/run/ostree-booted` exists (Silverblue, Kinoite, COSMIC Atomic, Fedora Bootc, Universal Blue):

* `dnf5daemon-server` is automatically disabled (and never installed by Boreal's RPM dependencies).
* **GUI apps** install cleanly from Flatpak; **CLI/developer tools** prompt with a calm recommendation to install via **Homebrew**, **Distrobox/Toolbx**, **`mise`**, or **`systemd-sysext`** for instant updates without rebooting (RPM layering remains available behind explicit `--atomic-layer` opt-in).
* **OS Deployment History & Rollback:** Inspect `Booted`, `Staged`, `Rollback`, and `Pinned` deployments, pin your known-good deployment before rebasing/switching container images, or roll back cleanly:
  ```bash
  boreal rollback --os
  ```
* **Zero-Layering `bootc` Images:** Build Boreal directly into custom bootable OCI desktop images using [`packaging/Containerfile.bootc-example`](../packaging/Containerfile.bootc-example) (verified `bootc container lint` clean).

---

## 7. Coexistence with GNOME Software & KDE Discover

Boreal coexists peacefully with Fedora's existing software centers without touching `/etc` or removing packages. To stop duplicate update notifications, duplicate launcher search hits, and GNOME Software's 305 MiB background service:

```bash
boreal coexistence status                 # Inspect current GNOME/KDE/PackageKit state
boreal coexistence enable                 # User-scoped, reversible handoff
boreal coexistence restore                # 1-click full restore from state.db backup
```

---

## 8. Optional KDE Plasma Frontend (`boreal-qt`)

KDE Plasma users who prefer native Breeze Qt6/Kirigami styling and server-side window decorations can install or build the optional thin `boreal-qt` frontend (`frontends/boreal-qt`):

```bash
# Build from source (requires cmake, gcc-c++, qt6-qtbase-devel, qt6-qtdeclarative-devel)
make -f packaging/Makefile qt

# Or build the RPM with the 7th boreal-qt subpackage enabled:
rpmbuild -bb --with qt packaging/boreal.spec
```

`boreal-qt` talks exclusively to `dev.boreal.Store1` over Session D-Bus, sharing the exact same catalog, updates, transaction queue, and zero-idle-RAM lifecycle as `boreal-gui` and `boreal`.

---

## 9. Interactive TUI (`boreal tui`) & Scriptable Exit Codes

Launch the full 7-tab terminal storefront anywhere (`boreal tui --tab=updates` to jump directly to Updates):

* `1`–`7` switch tabs (`Explore`, `Installed`, `Updates`, `CLI & Dev`, `Storage`, `History`, `Blueprints`)
* `/` focuses live `<10 ms` search; `f` cycles filters (`All` → `Verified` → `FOSS` → `CLI` → `Installed`)
* `j`/`k` or arrow keys navigate; `p` opens Permissions Matrix; `s` opens Source Comparison; `?` toggles Help; `q` quits.

### Scriptable Exit Codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Runtime or backend error |
| `2` | Invalid CLI usage or arguments |
| `10` | Pending updates detected (`boreal update --check`) |
| `11` | System reboot required (`needs-restarting` or staged offline update) |
| `12` | Blueprint drift detected (`boreal blueprint diff`) |
| `13` | Blocked by trust tier, GPG, SHA-256, or protected-package policy |

---

## 10. Legal, Privacy & Data Management

Boreal 0.3.6 adds an offline **Legal & Privacy** centre, discoverable from **Settings → Legal & Privacy** (`Ctrl+,`), the main application menu, **About Boreal**, and the first-launch welcome screen. Everything is native GTK4/Libadwaita; no WebKit, remote website or browser is required.

### Documents and licence explorer

The centre provides: Overview, Privacy Policy (`PRIVACY.md`), Terms of Use (`TERMS.md`), Software Licence, Third-Party Licences, Warranty & Disclaimers (`DISCLAIMER.md`), Copyright & Trademarks (`COPYRIGHT`, `TRADEMARK.md`), Security & Reporting (`SECURITY.md`), Data Management and Diagnostics & Export. Each legal document shows its document version and last-updated date, supports search within the document, copy full text, source-document link and selectable text, and preserves the official unmodified English GPL-3.0-or-later text as controlling. External links confirm the exact destination before opening your browser.

The **Third-Party Licence Explorer** is generated reproducibly from `Cargo.lock` via `cargo metadata` and bundled with `THIRD-PARTY-NOTICES.md` (`data/third-party-licenses.json`, verified by `scripts/check-license-compliance.py`). It lists name, exact version, SPDX/compound licence expression, bundled licence text, copyright notices, direct/transitive/system library type, bundled vs system status, source-availability notes (MPL) and verified HTTPS upstream/source links. Search, licence filters, dependency-type filters and alphabetical rows work instantly offline; select a row with the mouse or keyboard arrows to view attribution, copy the licence text or open the upstream page.

### Data management and diagnostics

**Data Management** shows live sizes for total Boreal storage, catalogue database, icon cache, screenshot cache, download cache, transaction history/state database, snapshots, config and data totals and diagnostic logs, plus storage locations with **Open Folder** buttons. Safe confirmed controls clear the icon/screenshot media cache, clear the download cache, clear finished transaction history (active, staged-reboot and interrupted-recovery entries are preserved), reset preferences, and replay the first-launch welcome. Cleanup stays inside Boreal-managed directories, does not follow symbolic links, refuses while an operation is active, and never deletes installed apps, `~/.var/app` app data, personal documents, snapshots, rollback information, credentials, active downloads or recovery journals.

**Diagnostics & Export** (and About Boreal) builds a local report and sanitises it by default before preview, copy or save. Usernames and home paths, hostnames, IP/MAC addresses, serials and unique device IDs, tokens, API keys, cookies, credentials, sensitive environment values, private repository URLs and sensitive URL query parameters are redacted. Boreal never uploads diagnostics. See `docs/DATA-FLOW-AUDIT.md` for the source-level data-flow audit.

### Command-line legal and privacy commands

These commands are fully offline, use no GTK and start no daemon:

```bash
boreal legal                        # Legal & Privacy overview
boreal legal privacy                # Privacy Policy
boreal legal terms                  # Terms of Use
boreal legal disclaimer             # Warranty & Disclaimers
boreal legal trademarks             # Copyright & Trademarks
boreal legal license                # GPL-3.0-or-later text
boreal legal security               # Security & Reporting
boreal legal --list                 # List available topics
boreal license                      # Print the GPL-3.0-or-later text
boreal licenses                     # List bundled third-party packages (A-Z)
boreal licenses --search serde      # Search name, version, SPDX, copyright, notes
boreal licenses --license MPL-2.0   # Filter by exact SPDX expression
boreal licenses --kind system       # direct, transitive, system (or all)
boreal licenses --show nucleo-matcher  # Full details and licence text
boreal licenses --json              # Machine-readable dataset
boreal privacy                      # Print the Privacy Policy
boreal privacy status               # Live privacy status and local data usage
```

Unknown legal topics or `--kind` values exit with code `2`; `--json`/`--yaml` emit structured output; an unknown `--show` package exits with code `1`. Piping output to `head`/`less` exits cleanly (141).
