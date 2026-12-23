# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Fedora 45+ RPM specification for Boreal — Next-Generation Fedora Linux App & Program Store
# Built 100% unvendored against Fedora system Rust crates and C shared libraries.

%bcond_without check
%bcond qt 0
# Convenience release-build fallback: fetch Rust crates from crates.io instead of
# requiring every crate to exist in the Fedora repositories yet. Default remains
# unvendored Fedora system-crate packaging for Fedora/Koji builds.
%bcond_with crates_io

%global app_id dev.boreal.Store
%global qt_app_id dev.boreal.StoreQt
%global selinuxtype targeted
%global selinux_module boreal_helper

Name:           boreal
Version:        0.3.7
Release:        %{?autorelease}%{!?autorelease:1%{?dist}}
Summary:        Next-generation Fedora Linux app and program store (GTK4 / Libadwaita)

License:        GPL-3.0-or-later
URL:            https://github.com/Jrixalo/boreal
Source0:        %{url}/archive/v%{version}/%{name}-%{version}.tar.gz

ExclusiveArch:  %{rust_arches}

# Unvendored Fedora 45 Rust toolchain & macros
BuildRequires:  cargo-rpm-macros >= 28
%if %{with crates_io}
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  clang
BuildRequires:  mold
%endif

# Verified Fedora 45 system C libraries (zero bundled SQLite / WebP / Flatpak / GTK)
BuildRequires:  pkgconfig(glycin-gtk4-2) >= 2.0
BuildRequires:  pkgconfig(sqlite3) >= 3.45.3
BuildRequires:  pkgconfig(flatpak) >= 1.16
BuildRequires:  pkgconfig(libwebp) >= 1.3
BuildRequires:  pkgconfig(gtk4) >= 4.18
BuildRequires:  pkgconfig(libadwaita-1) >= 1.7

# Desktop, AppStream 1.0 (NOT deprecated libappstream-glib), Systemd, SELinux tooling
BuildRequires:  appstream
BuildRequires:  bzip2
BuildRequires:  desktop-file-utils
BuildRequires:  selinux-policy-devel
BuildRequires:  systemd-rpm-macros

%if %{with qt}
# Optional thin Qt6 / Kirigami frontend (frontends/boreal-qt -> /usr/bin/boreal-qt)
BuildRequires:  cmake
BuildRequires:  gcc-c++
BuildRequires:  pkgconfig(Qt6Core)
BuildRequires:  pkgconfig(Qt6Quick)
BuildRequires:  pkgconfig(Qt6QuickControls2)
BuildRequires:  pkgconfig(Qt6DBus)
%endif

Requires:       %{name}-daemon = %{version}-%{release}
Requires:       %{name}-data = %{version}-%{release}
Requires:       glycin-loaders >= 2.0
Requires:       hicolor-icon-theme
Recommends:     %{name}-helper = %{version}-%{release}
Recommends:     %{name}-cli = %{version}-%{release}

%description
Boreal is a fast, native Fedora Linux app and program store supporting both
Mutable Fedora (Workstation, KDE Plasma, COSMIC, Spins) and Atomic Fedora
(Silverblue, Kinoite, COSMIC Atomic, bootc).

It unifies GUI application discovery, 76,000+ CLI/developer RPMs, Flatpak
permission and storage lifecycle management, commit rollbacks, firmware
updates, and declarative workstation blueprints behind a zero-idle-RAM
architecture.

This package provides the GTK4 / Libadwaita graphical storefront
(/usr/bin/boreal-gui) and desktop integration metadata.

%package daemon
Summary:        On-demand session daemon, catalog indexer, and desktop search providers for Boreal
Requires:       %{name}-data = %{version}-%{release}
# Rich dependency: pull dnf5daemon-server ONLY on Mutable hosts where dnf5 is installed,
# avoiding bloat on Atomic / rpm-ostree / bootc images.
Recommends:     (dnf5daemon-server >= 5.4 if dnf5)
Recommends:     dnf5daemon-server-polkit
Recommends:     flatpak >= 1.16
Recommends:     fwupd >= 2.0
Suggests:       %{name}-helper = %{version}-%{release}
%{?systemd_ordering}

%description daemon
On-demand, exit-on-idle (45s) user session D-Bus orchestrator (dev.boreal.Store1),
background catalog synchronization worker (boreal-sync), and desktop search
integrations for GNOME Shell (SearchProvider2), KDE Plasma (KRunner1), and
COSMIC Launcher (pop-launcher).

%package cli
Summary:        Headless command-line interface and ratatui TUI for Boreal
Requires:       %{name}-data = %{version}-%{release}
Recommends:     %{name}-daemon = %{version}-%{release}

%description cli
Headless command-line tool and interactive ratatui terminal UI (/usr/bin/boreal)
providing full parity with Boreal's search, lifecycle, permissions, snapshot,
rollback, and blueprint features with zero GTK or Wayland dependencies.

%package data
Summary:        Shared catalog metadata, curated drop-ins, and vendor policy profiles for Boreal
BuildArch:      noarch

%description data
Architecture-independent data files for Boreal, including Fedora Legal-compliant
vendor policy profiles (/usr/share/boreal/vendor.d/), curated tab drop-in
directories, Fluent localization bundles (/usr/share/boreal/locales/), CLI/ID
catalog overlays, and system configuration drop-in paths (/etc/boreal/).

%package helper
Summary:        Minimal privileged system D-Bus helper and Polkit policy for Boreal
Requires:       polkit >= 120
Recommends:     (%{name}-selinux = %{version}-%{release} if selinux-policy-targeted)
%{?systemd_ordering}

%description helper
Minimal, exit-on-idle (30s) privileged system D-Bus helper (dev.boreal.Helper1)
handling verified upstream Fedora daemon gaps (guarded dnf5 history undo and
rollback, validated repository and COPR management, FD-staged local RPMs,
bootc status/upgrade/switch/rollback, and systemd-sysext refresh) under Polkit
authorization and SELinux Enforcing domain transitions.

%package selinux
Summary:        SELinux targeted policy module for boreal-helper
BuildArch:      noarch
%{?selinux_requires}

%description selinux
SELinux targeted policy module confining /usr/libexec/boreal-helper
(boreal_helper_t) with domain transitions to rpm_t (dnf5) and install_t (bootc),
dedicated cache confinement (boreal_helper_var_cache_t / rpm_var_cache_t), and
zero access to user_home_t.

%if %{with qt}
%package qt
Summary:        Qt6 / Kirigami graphical storefront for Boreal (KDE Plasma)
Requires:       %{name}-daemon%{?_isa} = %{version}-%{release}
Requires:       %{name}-data = %{version}-%{release}
Requires:       hicolor-icon-theme
Recommends:     %{name}-helper = %{version}-%{release}

%description qt
Optional thin C++/QML Qt6 and Kirigami graphical frontend (/usr/bin/boreal-qt)
for Boreal, designed for native KDE Plasma Breeze and server-side decoration
integration while sharing the identical boreald Session D-Bus daemon
(dev.boreal.Store1) with zero core backend duplication.
%endif

%prep
%autosetup -n %{name}-%{version} -p1
%if %{without crates_io}
%cargo_prep
%endif

%generate_buildrequires
%if %{without crates_io}
%cargo_generate_buildrequires -n -f system-sqlite
%else
:
%endif

%build
# Fedora release build linking system sqlite3 and GTK/Libadwaita; uses crates.io only
# when built with --with crates_io for convenience binary releases.
%if %{with crates_io}
cargo build --release --workspace --no-default-features --features system-sqlite
%else
# Unvendored Fedora release build linking system sqlite3, flatpak, libwebp, gtk4, libadwaita, glycin-gtk4-2.
# Uses --no-default-features --features system-sqlite to disable rusqlite's bundled SQLite.
%cargo_build -- --workspace --no-default-features --features system-sqlite
%endif

# Compile targeted SELinux policy module
pushd packaging/selinux
make -f %{_datadir}/selinux/devel/Makefile %{selinux_module}.pp
bzip2 -9 -f %{selinux_module}.pp
popd

%if %{with qt}
# Build optional thin Qt6 / Kirigami frontend over dev.boreal.Store1
cmake -S frontends/boreal-qt -B build-qt \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX=%{_prefix}
cmake --build build-qt %{?_smp_mflags}
%endif

%install
# 1. User binaries
install -Dpm 0755 target/release/boreal-gui %{buildroot}%{_bindir}/boreal-gui
install -Dpm 0755 target/release/boreal %{buildroot}%{_bindir}/boreal

# 2. Internal daemons and workers
install -Dpm 0755 target/release/boreald %{buildroot}%{_libexecdir}/boreald
install -Dpm 0755 target/release/boreal-sync %{buildroot}%{_libexecdir}/boreal-sync
install -Dpm 0755 target/release/boreal-helper %{buildroot}%{_libexecdir}/boreal-helper

# 3. Systemd user & system units
install -Dpm 0644 packaging/systemd/user/boreald.service \
    %{buildroot}%{_userunitdir}/boreald.service
install -Dpm 0644 packaging/systemd/user/boreal-sync.service \
    %{buildroot}%{_userunitdir}/boreal-sync.service
install -Dpm 0644 packaging/systemd/user/boreal-sync.timer \
    %{buildroot}%{_userunitdir}/boreal-sync.timer
install -Dpm 0644 packaging/systemd/system/boreal-helper.service \
    %{buildroot}%{_unitdir}/boreal-helper.service

# 4. D-Bus activation & system bus policy
install -Dpm 0644 packaging/dbus/dev.boreal.Store1.service \
    %{buildroot}%{_datadir}/dbus-1/services/dev.boreal.Store1.service
install -Dpm 0644 packaging/dbus/dev.boreal.Helper1.service \
    %{buildroot}%{_datadir}/dbus-1/system-services/dev.boreal.Helper1.service
install -Dpm 0644 packaging/dbus/dev.boreal.Helper1.conf \
    %{buildroot}%{_datadir}/dbus-1/system.d/dev.boreal.Helper1.conf

# 5. Polkit action policy
install -Dpm 0644 packaging/polkit/dev.boreal.Helper1.policy \
    %{buildroot}%{_datadir}/polkit-1/actions/dev.boreal.Helper1.policy

# 6. Helper cache directory (labeled boreal_helper_var_cache_t / rpm_var_cache_t)
install -d -m 0750 %{buildroot}%{_localstatedir}/cache/boreal-helper
install -d -m 0750 %{buildroot}%{_localstatedir}/cache/boreal-helper/rpms

# 7. Desktop entry, AppStream 1.0 MetaInfo, icons, and DE search providers
install -Dpm 0644 packaging/desktop/%{app_id}.desktop \
    %{buildroot}%{_datadir}/applications/%{app_id}.desktop
install -Dpm 0644 packaging/desktop/%{app_id}.metainfo.xml \
    %{buildroot}%{_datadir}/metainfo/%{app_id}.metainfo.xml
install -Dpm 0644 packaging/desktop/icons/%{app_id}.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
install -Dpm 0644 packaging/desktop/icons/%{app_id}-symbolic.svg \
    %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg
install -Dpm 0644 packaging/desktop/%{app_id}-search-provider.ini \
    %{buildroot}%{_datadir}/gnome-shell/search-providers/%{app_id}-search-provider.ini
install -Dpm 0644 packaging/desktop/boreal-krunner.desktop \
    %{buildroot}%{_datadir}/krunner/dbusplugins/boreal-krunner.desktop

# 8. COSMIC pop-launcher plugin
install -d -m 0755 %{buildroot}%{_libexecdir}/pop-launcher/plugins/boreal
install -Dpm 0644 packaging/pop-launcher/plugin.ron \
    %{buildroot}%{_libexecdir}/pop-launcher/plugins/boreal/plugin.ron
install -Dpm 0644 packaging/pop-launcher/plugin.json \
    %{buildroot}%{_libexecdir}/pop-launcher/plugins/boreal/plugin.json
install -Dpm 0755 packaging/pop-launcher/boreal-pop-launcher \
    %{buildroot}%{_libexecdir}/pop-launcher/plugins/boreal/boreal-pop-launcher

# 9. Vendor policy profiles, overlays, Fluent locales & data/config drop-in directories
install -Dpm 0644 packaging/vendor.d/fedora-workstation.toml \
    %{buildroot}%{_datadir}/boreal/vendor.d/fedora-workstation.toml
install -Dpm 0644 packaging/vendor.d/fedora-atomic.toml \
    %{buildroot}%{_datadir}/boreal/vendor.d/fedora-atomic.toml
install -Dpm 0644 data/cli-overlay.json \
    %{buildroot}%{_datadir}/boreal/cli-overlay.json
install -Dpm 0644 data/id-equivalences.json \
    %{buildroot}%{_datadir}/boreal/id-equivalences.json
install -Dpm 0644 data/vendor-apps.json \
    %{buildroot}%{_datadir}/boreal/vendor-apps.json
install -d -m 0755 %{buildroot}%{_datadir}/boreal/curated.d
install -d -m 0755 %{buildroot}%{_datadir}/boreal/remediation.d
install -d -m 0755 %{buildroot}%{_datadir}/boreal/locales
install -d -m 0755 %{buildroot}%{_sysconfdir}/boreal/vendor.d
install -d -m 0755 %{buildroot}%{_sysconfdir}/boreal/curated.d
install -d -m 0755 %{buildroot}%{_sysconfdir}/boreal/remediation.d
if [ -d data/curated.d ]; then
    find data/curated.d -maxdepth 1 -type f -name '*.yaml' \
        -exec install -Dpm 0644 {} %{buildroot}%{_datadir}/boreal/curated.d/ \;
fi
for loc in en-US es ar; do
    install -Dpm 0644 "data/locales/${loc}/boreal.ftl" \
        "%{buildroot}%{_datadir}/boreal/locales/${loc}/boreal.ftl"
done

# 10. SELinux policy package
install -Dpm 0644 packaging/selinux/%{selinux_module}.pp.bz2 \
    %{buildroot}%{_datadir}/selinux/packages/%{selinux_module}.pp.bz2

%if %{with qt}
# 11. Optional Qt6 / Kirigami frontend
DESTDIR=%{buildroot} cmake --install build-qt
if [ ! -f %{buildroot}%{_datadir}/applications/%{qt_app_id}.desktop ]; then
    install -Dpm 0644 packaging/desktop/%{qt_app_id}.desktop \
        %{buildroot}%{_datadir}/applications/%{qt_app_id}.desktop
fi
%endif

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
%if %{with qt}
desktop-file-validate %{buildroot}%{_datadir}/applications/%{qt_app_id}.desktop
%endif
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/%{app_id}.metainfo.xml
%if %{with check}
%if %{with crates_io}
cargo test --workspace --no-default-features --features system-sqlite
%else
%cargo_test -- --workspace --no-default-features --features system-sqlite
%endif
%endif

%post daemon
%systemd_user_post boreald.service boreal-sync.timer

%preun daemon
%systemd_user_preun boreald.service boreal-sync.timer

%postun daemon
%systemd_user_postun_with_restart boreald.service

%post helper
%systemd_post boreal-helper.service

%preun helper
%systemd_preun boreal-helper.service

%postun helper
%systemd_postun_with_restart boreal-helper.service

%pre selinux
%selinux_relabel_pre -s %{selinuxtype}

%post selinux
%selinux_modules_install -s %{selinuxtype} %{_datadir}/selinux/packages/%{selinux_module}.pp.bz2

%postun selinux
if [ $1 -eq 0 ]; then
    %selinux_modules_uninstall -s %{selinuxtype} %{selinux_module}
fi

%posttrans selinux
%selinux_relabel_post -s %{selinuxtype}

%files
%license LICENSE
%doc README.md COPYRIGHT THIRD-PARTY-NOTICES.md TRADEMARK.md SECURITY.md CONTRIBUTING.md
%{_bindir}/boreal-gui
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/metainfo/%{app_id}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg

%files daemon
%license LICENSE
%{_libexecdir}/boreald
%{_libexecdir}/boreal-sync
%{_userunitdir}/boreald.service
%{_userunitdir}/boreal-sync.service
%{_userunitdir}/boreal-sync.timer
%{_datadir}/dbus-1/services/dev.boreal.Store1.service
%{_datadir}/gnome-shell/search-providers/%{app_id}-search-provider.ini
%{_datadir}/krunner/dbusplugins/boreal-krunner.desktop
%dir %{_libexecdir}/pop-launcher
%dir %{_libexecdir}/pop-launcher/plugins
%dir %{_libexecdir}/pop-launcher/plugins/boreal
%{_libexecdir}/pop-launcher/plugins/boreal/plugin.ron
%{_libexecdir}/pop-launcher/plugins/boreal/plugin.json
%{_libexecdir}/pop-launcher/plugins/boreal/boreal-pop-launcher

%files cli
%license LICENSE
%{_bindir}/boreal

%files data
%license LICENSE
%dir %{_datadir}/boreal
%{_datadir}/boreal/cli-overlay.json
%{_datadir}/boreal/id-equivalences.json
%{_datadir}/boreal/vendor-apps.json
%dir %{_datadir}/boreal/vendor.d
%{_datadir}/boreal/vendor.d/fedora-workstation.toml
%{_datadir}/boreal/vendor.d/fedora-atomic.toml
%{_datadir}/boreal/curated.d/
%dir %{_datadir}/boreal/remediation.d
%dir %{_datadir}/boreal/locales
%dir %{_datadir}/boreal/locales/en-US
%dir %{_datadir}/boreal/locales/es
%dir %{_datadir}/boreal/locales/ar
%{_datadir}/boreal/locales/en-US/boreal.ftl
%{_datadir}/boreal/locales/es/boreal.ftl
%{_datadir}/boreal/locales/ar/boreal.ftl
%dir %{_sysconfdir}/boreal
%dir %{_sysconfdir}/boreal/vendor.d
%dir %{_sysconfdir}/boreal/curated.d
%dir %{_sysconfdir}/boreal/remediation.d

%files helper
%license LICENSE
%{_libexecdir}/boreal-helper
%{_unitdir}/boreal-helper.service
%{_datadir}/dbus-1/system-services/dev.boreal.Helper1.service
%{_datadir}/dbus-1/system.d/dev.boreal.Helper1.conf
%{_datadir}/polkit-1/actions/dev.boreal.Helper1.policy
%dir %attr(0750,root,root) %{_localstatedir}/cache/boreal-helper
%dir %attr(0750,root,root) %{_localstatedir}/cache/boreal-helper/rpms

%files selinux
%license LICENSE
%{_datadir}/selinux/packages/%{selinux_module}.pp.bz2

%if %{with qt}
%files qt
%license LICENSE
%{_bindir}/boreal-qt
%{_datadir}/applications/%{qt_app_id}.desktop
%endif

%changelog
%{?autochangelog}%{!?autochangelog:* Wed Dec 23 2026 Boreal Contributors <dev@boreal.dev> - 0.3.7-1
- GitHub repository sources: add repositories by owner/repo or GitHub URL in Preferences → Sources or `boreal github add`, with 130 bundled curated GitHub repositories enabled by default, category metadata, enable/disable, open-on-GitHub and remove actions persisted in ~/.config/boreal/github-repos.json.
* Wed Dec 23 2026 Boreal Contributors <dev@boreal.dev> - 0.3.6-1
- Privacy, trust and transparency release: Legal & Privacy centre, offline third-party licence explorer, first-launch welcome, sanitised diagnostics, contextual safety notices, data management controls, data-flow audit, legal documentation, offline CLI legal/licences/privacy commands, and GPL IP/license hygiene.
* Wed Dec 23 2026 Boreal Contributors <dev@boreal.dev> - 0.3.5-1
- Migrate validation and live running-app detection, history/undo ID handling, storage catalog/download accounting, SIGPIPE broken-pipe handling, unknown install-target validation, and host-aware GUI chrome/curated tabs on non-Fedora hosts.
* Wed Dec 23 2026 Boreal Contributors <dev@boreal.dev> - 0.3.4-1
- Trust/catalog truth and CLI safety fixes: Flatpak permission metadata for all apps, real binary paths only, Homebrew gating, host-installed overlay detection, catalog engine-version invalidation, install source/file validation, blueprint export filtering/permissions, perms/snapshot/remove guards, sideload RPM warnings, and Fix-It host gating.
* Wed Dec 23 2026 Boreal Contributors <dev@boreal.dev> - 0.3.3-1
- Fix non-Fedora host detection and doctor reporting, dnf5 unavailable errors, browse/source-label search filtering, curated CLI overlay provenance, consistent installed counts, pin version resolution, info binary dedupe, sibling sync Flatpak counts, non-Fedora docs, and user-install boreal-sync lookup.
* Tue Dec 22 2026 Boreal Contributors <dev@boreal.dev> - 0.3.2-1
- Add custom flat ChatGPT and Google Antigravity app icons, fresh AI hub/vendor dialog screenshots, and updated docs.
* Tue Dec 22 2026 Boreal Contributors <dev@boreal.dev> - 0.3.1-1
- Flat Jrixalo Design System JX palette styling, aligned sidebar/content header chrome, removed glow/sheen/shadow effects, refreshed docs and screenshots.
* Tue Dec 22 2026 Boreal Contributors <dev@boreal.dev> - 0.3.0-1
- AI Tools hub with official ChatGPT and Google Antigravity vendor cards, curated AI chat assistants and CLI agents, ChatGPT verified RPM download, desktop action routing fix, user-install discovery fix, and easy install docs/assets.
* Tue Dec 22 2026 Boreal Contributors <dev@boreal.dev> - 0.2.0-1
- Categories Bento showcase with bespoke light/dark vector artwork, drill-down sorting, search relevance floor, Preferences refresh, native sudo askpass, and modal/theme polish.
* Tue Dec 22 2026 Boreal Contributors <dev@boreal.dev> - 0.1.0-1
- Initial Fedora 45 unvendored multi-subpackage specification with Fluent locales and optional boreal-qt.}
