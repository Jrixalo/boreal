# Boreal

**Boreal** is a fast, host-native app and program store for **Fedora Linux 45+**, built in 100% unvendored Rust with a GTK4/Libadwaita primary storefront, an optional thin Qt6/Kirigami frontend for KDE Plasma, an exit-on-idle session daemon, and a zero-GTK headless CLI + `ratatui` TUI — supporting both **Mutable Fedora** (Workstation, KDE Plasma, COSMIC, Spins) and **Atomic Fedora** (Silverblue, Kinoite, COSMIC Atomic, `bootc`).

## Documentation

* **[User Guide](docs/USER-GUIDE.md)** — `boreal-gui`, `/usr/bin/boreal` CLI & `boreal tui`, Standard vs. Power Mode (`Ctrl+Shift+D`), Two-Lane Updates, Flatseal/Warehouse/Gear Lever Lifecycle Cockpit, Blueprints, Atomic workflows, and `boreal-qt`.
* **[Architecture Guide](docs/ARCHITECTURE.md)** — Workspace crate map, `dev.boreal.Store1` & `dev.boreal.Helper1` D-Bus contracts, SQLite 3.54 atomic generation swap, 4-stage hybrid search, 4-pillar trust rules, and live Fedora 45 invariants.
* **[Fedora System-Wide Change Proposal](docs/FEDORA-CHANGE-PROPOSAL.md)** — Formal FESCo / Fedora Wiki proposal including live Fedora 45 benchmarks, legal/trademark compliance, reversible coexistence handoff, and test plan.

---

## Live Fedora 45 Benchmark Highlights

| Metric | Fedora 45 Status Quo | Boreal (Measured on Fedora 45) |
|---|---|---|
| **Idle Background RAM (closed)** | ~800 MiB (`gnome-software` + `packagekitd` + pinned `dnf5daemon` + helpers) | **0 MiB** (GUI exits on close; `boreald` 45 s / `boreal-helper` 30 s idle exit) |
| **Indexed Software Corpus** | 2,517 AppStream entries (3.67% of repos; 5 console apps) | **80,507 indexed apps & packages** (AppStream + 76,816 RPMs + `/usr/bin/*` + CLI overlay + Flatpaks) |
| **Full AppStream XML Parse** | Multi-second DOM rebuild | **326 ms** streaming zero-DOM parse across **105.7 MiB** of live XML |
| **Hybrid Search Latency** | Multi-hundred ms plugin queries | **`<10 ms`** (`p50 < 3 ms`, `p99 < 10 ms`) 4-stage B-tree + FTS5 + trigram + `nucleo-matcher` |
| **GUI Cold Start & Hybrid GPU** | Persistent service needed | **`<150 ms`** target Frame-1 (`catalog.current` RO mmap); **0 NVIDIA dGPU wake** (`GSK_RENDERER=gl` + `GDK_DISABLE=vulkan`) |
| **Fedora Rust Packaging** | Hundreds of vendored crates | **100% unvendored** Fedora 45 system crates & shared C libraries (0 vendoring) |

---

## Quick Start

### 1. Build & Run Locally

```bash
# Development build (bundled SQLite for quick iteration)
make -f packaging/Makefile build
make -f packaging/Makefile test

# Fedora 45 unvendored system-linked release build
make -f packaging/Makefile SYSTEM_SQLITE=1 release
```

### 2. Daily-Use User Install (No Root Required)

Install release binaries, user systemd units (`boreald.service`, `boreal-sync.timer`), Session D-Bus activation, desktop entry, vector icons, curated tabs, overlays, and Fluent locales directly into `~/.local/`:

```bash
make -f packaging/Makefile release install-user
```

Then synchronize your live Fedora catalog and launch Boreal:

```bash
boreal sync
boreal doctor
boreal search rg
boreal tui
boreal-gui
```

To enable periodic background sync (`Nice=15`, `IOSchedulingClass=idle`, battery-aware in-process):

```bash
systemctl --user enable --now boreal-sync.timer
```

To cleanly remove the user installation (preserving user snapshots and state):

```bash
make -f packaging/Makefile uninstall-user
```

### 3. Optional KDE Plasma Qt6 / Kirigami Frontend (`boreal-qt`)

```bash
make -f packaging/Makefile qt
```

Or build the RPM with all 7 subpackages including `boreal-qt`:

```bash
rpmspec --with qt -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' packaging/boreal.spec
```

---

## Architecture & Multi-Subpackage RPM Layout

| RPM Subpackage | Installed Artifacts | Role |
|---|---|---|
| **`boreal`** | `/usr/bin/boreal-gui`, `dev.boreal.Store.{desktop,metainfo.xml}`, icons | Native GTK4/Libadwaita storefront opening `catalog.current` read-only on Frame-1; exits on window close. |
| **`boreal-daemon`** | `/usr/libexec/{boreald,boreal-sync}`, user systemd units, `dev.boreal.Store1`, GNOME `SearchProvider2`, KDE `KRunner1`, COSMIC `pop-launcher` | Exit-on-idle (45 s) Session D-Bus orchestrator, SQLite WAL/FTS5 catalog indexer, and desktop search providers. Rich dep `Recommends: (dnf5daemon-server >= 5.4 if dnf5)` keeps Atomic images clean. |
| **`boreal-cli`** | `/usr/bin/boreal` | Headless CLI (`--json`, `--yaml`, `--format=rofi\|fuzzel\|wofi`, `--waybar-json`) and 7-tab `ratatui` TUI with **zero GTK/Wayland dependencies**. |
| **`boreal-data`** (`noarch`) | `/usr/share/boreal/{vendor.d,curated.d,remediation.d,locales/{en-US,es,ar}/boreal.ftl,cli-overlay.json,id-equivalences.json}` | Fedora Legal-compliant vendor policy profiles, live-reloading curated YAML drop-ins, Fluent locales, and catalog overlays. |
| **`boreal-helper`** | `/usr/libexec/boreal-helper`, `boreal-helper.service`, `dev.boreal.Helper1.{service,conf,policy}` | Minimal exit-on-idle (30 s) privileged System D-Bus helper covering verified upstream daemon gaps (`dnf5` history undo/rollback, validated `.repo`/COPR, FD-staged local RPMs, `bootc`, `systemd-sysext`) under Polkit. |
| **`boreal-selinux`** (`noarch`) | `boreal_helper.pp.bz2` | Targeted SELinux policy confining `boreal_helper_t` with Fedora 45 transitions to `rpm_t` (`dnf5`) and `install_t` (`bootc`) and zero `user_home_t` access. |
| **`boreal-qt`** *(optional, `--with qt`)* | `/usr/bin/boreal-qt`, `dev.boreal.StoreQt.desktop` | Thin C++20/QML Qt6/Kirigami frontend sharing `dev.boreal.Store1` for native KDE Plasma Breeze/SSD integration. |

---

## Atomic / `bootc` Image Integration

Bake Boreal directly into Fedora Silverblue, Kinoite, COSMIC Atomic, or Universal Blue OCI images with **zero client-side RPM layering** and full `bootc container lint` compliance using [`packaging/Containerfile.bootc-example`](packaging/Containerfile.bootc-example):

```bash
podman build -f packaging/Containerfile.bootc-example \
    --build-arg BASE_IMAGE=quay.io/fedora/fedora-silverblue:45 \
    -t ghcr.io/<you>/fedora-silverblue-boreal:45 .
```

---

## Local CI & Packaging Verification

Run the complete local verification suite (`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, zero-GTK verification on `boreal-cli`, `desktop-file-validate`, `appstreamcli validate --no-net`, Polkit DTD `xmllint`, `rpmspec --parse` for both 6-package default and 7-package `--with qt`, optional SELinux module build, and optional `boreal-qt` CMake build):

```bash
./scripts/verify-all.sh
# Or packaging checks only:
./scripts/verify-all.sh --packaging-only
# Or via Makefile:
make -f packaging/Makefile verify-all
```

---

## Fedora Legal & Trademark Discipline

* Boreal uses the neutral upstream reverse-DNS namespace **`dev.boreal.*`** and does not squat on `org.fedoraproject.*`.
* Official Fedora builds ship with **zero non-free or third-party repositories enabled by default** and **zero hardcoded patent-encumbered codec swap tables**. Third-party enablement integrates strictly with Fedora's `fedora-third-party` and `fedora-cisco-openh264` opt-in flows.

## License

Boreal is free software licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) for the full license text. AppStream metadata in `packaging/desktop/dev.boreal.Store.metainfo.xml` is licensed under `CC0-1.0`.
