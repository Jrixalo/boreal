<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boreal Qt (`frontends/boreal-qt/`)

Thin C++20 + Qt6/QML frontend for **Boreal**, proving Boreal's toolkit-agnostic `dev.boreal.Store1` D-Bus architecture on **KDE Plasma Wayland**.

## Architecture Guarantees

- **100% Asynchronous Session D-Bus Client:** Talks exclusively to `dev.boreal.Store1` at `/dev/boreal/Store1` using `Qt6::DBus` (`QDBusConnection::sessionBus().asyncCall(...)` + `QDBusPendingCallWatcher`).
- **Zero Rust FFI & Zero SQLite Linking:** Does not link `boreal-core`, `rusqlite`, `libdnf5`, or any Rust crate — all catalog queries, trust assessments, two-lane updates, transaction queuing, and Flatpak permission overrides come directly from `boreald`.
- **Native KDE Plasma Integration:** Sets desktop file name `dev.boreal.StoreQt` for native KWin SSD window decorations and Wayland `app_id`, uses `SystemPalette` so every surface automatically tracks Breeze Light/Dark and the KDE Accent Color, and optionally detects `KF6Kirigami` at CMake configure time (`-DBOREAL_HAS_KIRIGAMI=1`) while compiling cleanly with native `QtQuick.Controls` when `kf6-kirigami-devel` is absent.

## Session D-Bus Interfaces Used

| Interface | Methods / Signals |
| :--- | :--- |
| `dev.boreal.Store1.Catalog` | `GetHostProfile`, `Search`, `GetApp`, `CatalogStats`, `TriggerSync`, `CatalogUpdated` (signal) |
| `dev.boreal.Store1.Updates` | `GetUpdatePlan`, `GetCoexistenceStatus` |
| `dev.boreal.Store1.Transactions` | `ListQueue`, `EnqueuePlan`, `CancelTx`, `StateChanged` (signal) |
| `dev.boreal.Store1.Permissions` | `GetFlatpakOverrides`, `ResetFlatpakOverrides` |

## Building & Installing

Build out-of-tree so the source directory stays clean:

```bash
cmake -S frontends/boreal-qt -B /tmp/boreal-qt-build -DCMAKE_BUILD_TYPE=Release
cmake --build /tmp/boreal-qt-build -j"$(nproc)"
```

Install into `/usr/local` (or pass `-DCMAKE_INSTALL_PREFIX=/usr`):

```bash
cmake --install /tmp/boreal-qt-build
```

Installs:
- `bin/boreal-qt`
- `share/applications/dev.boreal.StoreQt.desktop`

## CLI Options & Keyboard Shortcuts

- `boreal-qt --version` / `boreal-qt --help` — works cleanly in both GUI and headless environments.
- `boreal-qt --power-mode` (`-p`) — starts with progressive-disclosure Power Mode enabled.
- `Ctrl+Shift+D` — toggle Power Mode.
- `Ctrl+F` — focus instant debounced search bar.
- `Alt+1` / `Alt+2` / `Alt+3` — switch between Explore, Updates, and the collapsible Activity Queue drawer.
- `F5` / `Ctrl+R` — reconnect / refresh active view.
