# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Developer & Packager Makefile for Boreal
#
# Usage from repository root:
#   make -f packaging/Makefile help
#   make -f packaging/Makefile release install-user
#   make -f packaging/Makefile SYSTEM_SQLITE=1 release
#   make -f packaging/Makefile verify-all
#
# Also works directly from packaging/:
#   make -C packaging validate-packaging

SHELL := /usr/bin/env bash
.SHELLFLAGS := -euo pipefail -c

ROOT_DIR        := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
CARGO           ?= cargo
CMAKE           ?= cmake
RPMSPEC         ?= rpmspec
NPROC           ?= $(shell nproc 2>/dev/null || echo 4)

# Set SYSTEM_SQLITE=1 to build unvendored against Fedora's system sqlite-devel
SYSTEM_SQLITE   ?= 0
ifeq ($(SYSTEM_SQLITE),1)
CARGO_FEATURE_FLAGS := --no-default-features --features system-sqlite
else
CARGO_FEATURE_FLAGS :=
endif

QT_SRC_DIR      := $(ROOT_DIR)/frontends/boreal-qt
QT_BUILD_DIR    := $(ROOT_DIR)/target/qt-build
SELINUX_SRC_DIR := $(ROOT_DIR)/packaging/selinux
SELINUX_OUT_DIR := $(ROOT_DIR)/target/selinux
SELINUX_SHAREDIR ?= /usr/share/selinux
SELINUX_MAKEFILE ?= $(SELINUX_SHAREDIR)/devel/Makefile

# User-scoped installation prefix (no root required)
USER_PREFIX     ?= $(HOME)/.local
USER_BIN_DIR    := $(USER_PREFIX)/bin
USER_LIBEXEC    := $(USER_PREFIX)/libexec/boreal
USER_SHARE_DIR  := $(USER_PREFIX)/share
USER_SYSTEMD    := $(HOME)/.config/systemd/user

.DEFAULT_GOAL := help

.PHONY: help build release test clippy fmt-check qt selinux \
        install-user uninstall-user release-assets validate-packaging verify-all \
        license-check provenance-check

help:
	@printf "Boreal Developer & Packager Targets:\n"
	@printf "  build               Debug workspace build (cargo build --workspace)\n"
	@printf "  release             Release workspace build (set SYSTEM_SQLITE=1 for unvendored)\n"
	@printf "  test                Run full workspace unit & integration tests\n"
	@printf "  clippy              Strict clippy lint gate (-D warnings)\n"
	@printf "  fmt-check           Verify rustfmt formatting across workspace\n"
	@printf "  qt                  Build optional Qt6 / Kirigami frontend (frontends/boreal-qt)\n"
	@printf "  selinux             Compile packaging/selinux/boreal_helper.pp.bz2\n"
	@printf "  install-user        Install release binaries, user units & desktop files to ~/.local\n"
	@printf "  release-assets      Build user-install release bundle + SHA256SUMS in dist/\n"
	@printf "  uninstall-user      Remove user-installed Boreal binaries, units & desktop files\n"
	@printf "  validate-packaging  Validate .desktop, AppStream, Polkit XML, D-Bus XML & .spec\n"
	@printf "  license-check       Check SPDX headers, dependency licenses & THIRD-PARTY-NOTICES\n"
	@printf "  provenance-check    Check source provenance & release metadata consistency\n"
	@printf "  verify-all          Run complete local CI suite (scripts/verify-all.sh)\n"

build:
	cd "$(ROOT_DIR)" && $(CARGO) build --workspace $(CARGO_FEATURE_FLAGS)

release:
	cd "$(ROOT_DIR)" && $(CARGO) build --release --workspace $(CARGO_FEATURE_FLAGS)

test:
	cd "$(ROOT_DIR)" && $(CARGO) test --workspace $(CARGO_FEATURE_FLAGS)

clippy:
	cd "$(ROOT_DIR)" && $(CARGO) clippy --workspace --all-targets $(CARGO_FEATURE_FLAGS) -- -D warnings

fmt-check:
	cd "$(ROOT_DIR)" && $(CARGO) fmt --all -- --check

qt:
	@if [[ ! -f "$(QT_SRC_DIR)/CMakeLists.txt" ]]; then \
		echo "ERROR: $(QT_SRC_DIR)/CMakeLists.txt not found." >&2; \
		exit 1; \
	fi
	$(CMAKE) -S "$(QT_SRC_DIR)" -B "$(QT_BUILD_DIR)" \
		-DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_INSTALL_PREFIX="$(USER_PREFIX)"
	$(CMAKE) --build "$(QT_BUILD_DIR)" -j"$(NPROC)"

selinux:
	@if [[ ! -f "$(SELINUX_MAKEFILE)" ]]; then \
		echo "ERROR: $(SELINUX_MAKEFILE) not found." >&2; \
		echo "Install 'selinux-policy-devel' or override SELINUX_SHAREDIR=/path/to/usr/share/selinux." >&2; \
		exit 1; \
	fi
	mkdir -p "$(SELINUX_OUT_DIR)"
	cp "$(SELINUX_SRC_DIR)"/boreal_helper.{te,fc,if} "$(SELINUX_OUT_DIR)/"
	$(MAKE) -C "$(SELINUX_OUT_DIR)" -f "$(SELINUX_MAKEFILE)" \
		SHAREDIR="$(SELINUX_SHAREDIR)" boreal_helper.pp
	bzip2 -9 -k -f "$(SELINUX_OUT_DIR)/boreal_helper.pp"
	@ls -lh "$(SELINUX_OUT_DIR)/boreal_helper.pp" "$(SELINUX_OUT_DIR)/boreal_helper.pp.bz2"

install-user:
	@for bin in boreal-gui boreal boreald boreal-sync; do \
		if [[ ! -x "$(ROOT_DIR)/target/release/$${bin}" ]]; then \
			echo "ERROR: target/release/$${bin} not found. Run 'make -f packaging/Makefile release' first." >&2; \
			exit 1; \
		fi; \
	done
	@echo "==> Installing Boreal release binaries into $(USER_PREFIX) (no root required)..."
	install -Dpm 0755 "$(ROOT_DIR)/target/release/boreal-gui" "$(USER_BIN_DIR)/boreal-gui"
	install -Dpm 0755 "$(ROOT_DIR)/target/release/boreal" "$(USER_BIN_DIR)/boreal"
	install -Dpm 0755 "$(ROOT_DIR)/target/release/boreald" "$(USER_LIBEXEC)/boreald"
	install -Dpm 0755 "$(ROOT_DIR)/target/release/boreal-sync" "$(USER_LIBEXEC)/boreal-sync"
	ln -sfn ../libexec/boreal/boreal-sync "$(USER_BIN_DIR)/boreal-sync"

	@echo "==> Installing user systemd units & Session D-Bus activation..."
	install -d -m 0755 "$(USER_SYSTEMD)" "$(USER_SHARE_DIR)/dbus-1/services"
	sed -e "s|/usr/libexec/boreald|$(USER_LIBEXEC)/boreald|g" \
		"$(ROOT_DIR)/packaging/systemd/user/boreald.service" \
		> "$(USER_SYSTEMD)/boreald.service"
	sed -e "s|/usr/libexec/boreal-sync|$(USER_LIBEXEC)/boreal-sync|g" \
		"$(ROOT_DIR)/packaging/systemd/user/boreal-sync.service" \
		> "$(USER_SYSTEMD)/boreal-sync.service"
	install -Dpm 0644 "$(ROOT_DIR)/packaging/systemd/user/boreal-sync.timer" \
		"$(USER_SYSTEMD)/boreal-sync.timer"
	sed -e "s|/usr/libexec/boreald|$(USER_LIBEXEC)/boreald|g" \
		"$(ROOT_DIR)/packaging/dbus/dev.boreal.Store1.service" \
		> "$(USER_SHARE_DIR)/dbus-1/services/dev.boreal.Store1.service"

	@echo "==> Installing desktop entries, vector icons & search provider metadata..."
	install -d -m 0755 \
		"$(USER_SHARE_DIR)/applications" \
		"$(USER_SHARE_DIR)/icons/hicolor/scalable/apps" \
		"$(USER_SHARE_DIR)/icons/hicolor/symbolic/apps" \
		"$(USER_SHARE_DIR)/metainfo"
	sed -e "s|/usr/bin/boreal-gui|$(USER_BIN_DIR)/boreal-gui|g" \
		"$(ROOT_DIR)/packaging/desktop/dev.boreal.Store.desktop" \
		> "$(USER_SHARE_DIR)/applications/dev.boreal.Store.desktop"
	install -Dpm 0644 "$(ROOT_DIR)/packaging/desktop/dev.boreal.Store.metainfo.xml" \
		"$(USER_SHARE_DIR)/metainfo/dev.boreal.Store.metainfo.xml"
	install -Dpm 0644 "$(ROOT_DIR)/packaging/desktop/icons/dev.boreal.Store.svg" \
		"$(USER_SHARE_DIR)/icons/hicolor/scalable/apps/dev.boreal.Store.svg"
	install -Dpm 0644 "$(ROOT_DIR)/packaging/desktop/icons/dev.boreal.Store-symbolic.svg" \
		"$(USER_SHARE_DIR)/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg"

	@echo "==> Installing shared vendor profiles, curated tabs, overlays & locales..."
	install -Dpm 0644 "$(ROOT_DIR)/packaging/vendor.d/fedora-workstation.toml" \
		"$(USER_SHARE_DIR)/boreal/vendor.d/fedora-workstation.toml"
	install -Dpm 0644 "$(ROOT_DIR)/packaging/vendor.d/fedora-atomic.toml" \
		"$(USER_SHARE_DIR)/boreal/vendor.d/fedora-atomic.toml"
	install -Dpm 0644 "$(ROOT_DIR)/data/cli-overlay.json" \
		"$(USER_SHARE_DIR)/boreal/cli-overlay.json"
	install -Dpm 0644 "$(ROOT_DIR)/data/id-equivalences.json" \
		"$(USER_SHARE_DIR)/boreal/id-equivalences.json"
	install -Dpm 0644 "$(ROOT_DIR)/data/vendor-apps.json" \
		"$(USER_SHARE_DIR)/boreal/vendor-apps.json"
	install -d -m 0755 "$(USER_SHARE_DIR)/boreal/curated.d"
	find "$(ROOT_DIR)/data/curated.d" -maxdepth 1 -type f -name '*.yaml' \
		-exec install -Dpm 0644 {} "$(USER_SHARE_DIR)/boreal/curated.d/" \;
	@if [[ -d "$(ROOT_DIR)/data/locales" ]]; then \
		for loc in en-US es ar; do \
			if [[ -f "$(ROOT_DIR)/data/locales/$${loc}/boreal.ftl" ]]; then \
				install -Dpm 0644 "$(ROOT_DIR)/data/locales/$${loc}/boreal.ftl" \
					"$(USER_SHARE_DIR)/boreal/locales/$${loc}/boreal.ftl"; \
			fi; \
		done; \
	fi

	@if [[ -x "$(QT_BUILD_DIR)/boreal-qt" ]]; then \
		echo "==> Installing optional boreal-qt binary & desktop entry..."; \
		install -Dpm 0755 "$(QT_BUILD_DIR)/boreal-qt" "$(USER_BIN_DIR)/boreal-qt"; \
		sed -e "s|/usr/bin/boreal-qt|$(USER_BIN_DIR)/boreal-qt|g" \
			"$(ROOT_DIR)/packaging/desktop/dev.boreal.StoreQt.desktop" \
			> "$(USER_SHARE_DIR)/applications/dev.boreal.StoreQt.desktop"; \
	fi

	@if command -v update-desktop-database >/dev/null 2>&1; then \
		update-desktop-database -q "$(USER_SHARE_DIR)/applications" || true; \
	fi
	@if command -v gtk4-update-icon-cache >/dev/null 2>&1; then \
		gtk4-update-icon-cache -q -t -f "$(USER_SHARE_DIR)/icons/hicolor" || true; \
	fi
	@if command -v systemctl >/dev/null 2>&1; then \
		systemctl --user daemon-reload 2>/dev/null || true; \
	fi
	@printf "\nBoreal user install complete in %s!\n" "$(USER_PREFIX)"
	@printf "Ensure %s is in your PATH, then run:\n" "$(USER_BIN_DIR)"
	@printf "  boreal sync && boreal-gui\n"
	@printf "Optional periodic catalog sync:\n"
	@printf "  systemctl --user enable --now boreal-sync.timer\n"
	@printf "Note: Privileged system actions (bootc / dnf5 history undo) require the system RPM 'boreal-helper'.\n"

uninstall-user:
	@if command -v systemctl >/dev/null 2>&1; then \
		systemctl --user disable --now boreal-sync.timer 2>/dev/null || true; \
		systemctl --user stop boreald.service 2>/dev/null || true; \
	fi
	rm -f \
		"$(USER_BIN_DIR)/boreal-gui" \
		"$(USER_BIN_DIR)/boreal" \
		"$(USER_BIN_DIR)/boreal-qt" \
		"$(USER_BIN_DIR)/boreal-sync" \
		"$(USER_LIBEXEC)/boreald" \
		"$(USER_LIBEXEC)/boreal-sync" \
		"$(USER_SYSTEMD)/boreald.service" \
		"$(USER_SYSTEMD)/boreal-sync.service" \
		"$(USER_SYSTEMD)/boreal-sync.timer" \
		"$(USER_SHARE_DIR)/dbus-1/services/dev.boreal.Store1.service" \
		"$(USER_SHARE_DIR)/applications/dev.boreal.Store.desktop" \
		"$(USER_SHARE_DIR)/applications/dev.boreal.StoreQt.desktop" \
		"$(USER_SHARE_DIR)/metainfo/dev.boreal.Store.metainfo.xml" \
		"$(USER_SHARE_DIR)/icons/hicolor/scalable/apps/dev.boreal.Store.svg" \
		"$(USER_SHARE_DIR)/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg" \
		"$(USER_SHARE_DIR)/boreal/cli-overlay.json" \
		"$(USER_SHARE_DIR)/boreal/id-equivalences.json" \
		"$(USER_SHARE_DIR)/boreal/vendor-apps.json"
	rm -rf \
		"$(USER_LIBEXEC)" \
		"$(USER_SHARE_DIR)/boreal/vendor.d" \
		"$(USER_SHARE_DIR)/boreal/curated.d" \
		"$(USER_SHARE_DIR)/boreal/locales"
	@if command -v update-desktop-database >/dev/null 2>&1; then \
		update-desktop-database -q "$(USER_SHARE_DIR)/applications" || true; \
	fi
	@if command -v systemctl >/dev/null 2>&1; then \
		systemctl --user daemon-reload 2>/dev/null || true; \
	fi
	@printf "Boreal user installation removed from %s.\n" "$(USER_PREFIX)"
	@printf "Preserved user data/state in ~/.local/share/boreal/{snapshots,migrations,appimages} and ~/.local/state/boreal/.\n"

validate-packaging:
	desktop-file-validate "$(ROOT_DIR)/packaging/desktop/dev.boreal.Store.desktop"
	desktop-file-validate "$(ROOT_DIR)/packaging/desktop/dev.boreal.StoreQt.desktop"
	appstreamcli validate --no-net "$(ROOT_DIR)/packaging/desktop/dev.boreal.Store.metainfo.xml"
	@if [[ -f /usr/share/polkit-1/policyconfig-1.dtd ]]; then \
		xmllint --nonet --noout --dtdvalid /usr/share/polkit-1/policyconfig-1.dtd \
			"$(ROOT_DIR)/packaging/polkit/dev.boreal.Helper1.policy"; \
	else \
		xmllint --nonet --noout "$(ROOT_DIR)/packaging/polkit/dev.boreal.Helper1.policy"; \
	fi
	xmllint --nonet --noout "$(ROOT_DIR)/packaging/dbus/dev.boreal.Helper1.conf"
	$(RPMSPEC) --parse "$(ROOT_DIR)/packaging/boreal.spec" >/dev/null
	$(RPMSPEC) --with qt --parse "$(ROOT_DIR)/packaging/boreal.spec" >/dev/null
	@echo "Default subpackages (6):"
	@$(RPMSPEC) -q --qf '  %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' "$(ROOT_DIR)/packaging/boreal.spec"
	@echo "With --with qt subpackages (7):"
	@$(RPMSPEC) --with qt -q --qf '  %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' "$(ROOT_DIR)/packaging/boreal.spec"

release-assets:
	"$(ROOT_DIR)/scripts/build-release-assets.sh"

license-check:
	cd "$(ROOT_DIR)" && python3 scripts/check-license-compliance.py --check

provenance-check:
	cd "$(ROOT_DIR)" && python3 scripts/release-provenance.py verify-metadata

verify-all:
	"$(ROOT_DIR)/scripts/verify-all.sh"
