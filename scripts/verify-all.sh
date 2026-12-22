#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Complete local CI verification script for Boreal.
#
# Checks:
#   1. cargo fmt --all -- --check
#   2. cargo clippy --workspace --all-targets -- -D warnings
#   3. cargo test --workspace
#   4. Zero-GTK / zero-Wayland verification on boreal-cli (cargo tree + ldd)
#   5. desktop-file-validate on dev.boreal.Store.desktop (+ StoreQt.desktop)
#   6. appstreamcli validate --no-net on dev.boreal.Store.metainfo.xml
#   7. xmllint --nonet --dtdvalid Polkit policy & D-Bus system bus XML
#   8. rpmspec --parse (default 6 subpackages & --with qt 7 subpackages)
#   9. Optional SELinux policy compilation (when selinux-policy-devel is installed)
#  10. Optional boreal-qt CMake build (when frontends/boreal-qt & Qt6 are present)
#  11. SPDX, copyright, Cargo dependency license & THIRD-PARTY-NOTICES checks
#  12. Source provenance & release metadata consistency checks
#
# Usage:
#   ./scripts/verify-all.sh [--packaging-only] [--skip-qt] [--require-qt] [--system-sqlite]

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

PACKAGING_ONLY=0
SKIP_QT=0
REQUIRE_QT=0
SYSTEM_SQLITE=0

for arg in "$@"; do
    case "${arg}" in
        --packaging-only) PACKAGING_ONLY=1 ;;
        --skip-qt)        SKIP_QT=1 ;;
        --require-qt)     REQUIRE_QT=1 ;;
        --system-sqlite)  SYSTEM_SQLITE=1 ;;
        -h|--help)
            sed -n '2,22p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: ${arg}" >&2
            exit 2
            ;;
    esac
done

# Color helpers (honor NO_COLOR)
if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
    C_GREEN=$'\033[1;32m'
    C_RED=$'\033[1;31m'
    C_YELLOW=$'\033[1;33m'
    C_BLUE=$'\033[1;34m'
    C_RESET=$'\033[0m'
else
    C_GREEN="" C_RED="" C_YELLOW="" C_BLUE="" C_RESET=""
fi

PASS_COUNT=0
FAIL_COUNT=0
SKIP_COUNT=0
SUMMARY_LINES=()

record_pass() {
    PASS_COUNT=$((PASS_COUNT + 1))
    SUMMARY_LINES+=("${C_GREEN}[PASS]${C_RESET} $1")
}

record_fail() {
    FAIL_COUNT=$((FAIL_COUNT + 1))
    SUMMARY_LINES+=("${C_RED}[FAIL]${C_RESET} $1")
}

record_skip() {
    SKIP_COUNT=$((SKIP_COUNT + 1))
    SUMMARY_LINES+=("${C_YELLOW}[SKIP]${C_RESET} $1")
}

run_step() {
    local label="$1"
    shift
    printf "\n%s==> %s%s\n" "${C_BLUE}" "${label}" "${C_RESET}"
    if "$@"; then
        record_pass "${label}"
    else
        record_fail "${label}"
    fi
}

CARGO_FEATURES=()
if [[ "${SYSTEM_SQLITE}" -eq 1 ]]; then
    CARGO_FEATURES=(--no-default-features --features system-sqlite)
fi

cd "${ROOT_DIR}"

# ------------------------------------------------------------------------------
# 1–4. Rust Workspace Verification (fmt, clippy, test, zero-GTK boreal-cli)
# ------------------------------------------------------------------------------
if [[ "${PACKAGING_ONLY}" -eq 0 ]]; then
    run_step "Rust formatting (cargo fmt --all -- --check)" \
        cargo fmt --all -- --check

    run_step "Rust lints (cargo clippy --workspace --all-targets -- -D warnings)" \
        cargo clippy --workspace --all-targets "${CARGO_FEATURES[@]}" -- -D warnings

    run_step "Rust workspace tests (cargo test --workspace)" \
        cargo test --workspace "${CARGO_FEATURES[@]}"

    check_cli_zero_gtk() {
        local tree_out
        tree_out="$(cargo tree -p boreal-cli --edges normal "${CARGO_FEATURES[@]}")"
        if grep -Eiq '\b(gtk4|libadwaita|gdk4|gsk4|libglycin|cairo-rs|pango)\b' <<<"${tree_out}"; then
            echo "ERROR: boreal-cli dependency graph contains forbidden GUI crates!" >&2
            grep -Ei '\b(gtk4|libadwaita|gdk4|gsk4|libglycin|cairo-rs|pango)\b' <<<"${tree_out}" >&2
            return 1
        fi
        echo "cargo tree -p boreal-cli: zero GTK/Adwaita/Wayland crates confirmed."

        local cli_bin=""
        if [[ -x "${ROOT_DIR}/target/release/boreal" ]]; then
            cli_bin="${ROOT_DIR}/target/release/boreal"
        elif [[ -x "${ROOT_DIR}/target/debug/boreal" ]]; then
            cli_bin="${ROOT_DIR}/target/debug/boreal"
        fi

        if [[ -n "${cli_bin}" ]] && command -v ldd >/dev/null 2>&1; then
            local ldd_out
            ldd_out="$(ldd "${cli_bin}")"
            if grep -Eiq 'libgtk|libadwaita|libgdk|libwayland|libX11|libglycin' <<<"${ldd_out}"; then
                echo "ERROR: ${cli_bin} dynamically links forbidden GUI libraries!" >&2
                grep -Ei 'libgtk|libadwaita|libgdk|libwayland|libX11|libglycin' <<<"${ldd_out}" >&2
                return 1
            fi
            echo "ldd ${cli_bin}: zero GTK/Adwaita/Wayland/X11 dynamic links confirmed."
        fi
    }
    run_step "Zero-GTK verification on boreal-cli" check_cli_zero_gtk
else
    record_skip "Rust fmt / clippy / test / zero-GTK (--packaging-only)"
fi

# ------------------------------------------------------------------------------
# 11–12. License, dependency compliance & source provenance
# ------------------------------------------------------------------------------
run_step "SPDX, dependency license & THIRD-PARTY-NOTICES compliance" \
    python3 "${ROOT_DIR}/scripts/check-license-compliance.py" --check

run_step "Source provenance & release metadata consistency" \
    python3 "${ROOT_DIR}/scripts/release-provenance.py" verify-metadata

# ------------------------------------------------------------------------------
# 5–8. Packaging, Desktop, AppStream, Polkit DTD & RPM Spec Validation
# ------------------------------------------------------------------------------
check_desktop_files() {
    desktop-file-validate packaging/desktop/dev.boreal.Store.desktop
    if [[ -f packaging/desktop/dev.boreal.StoreQt.desktop ]]; then
        desktop-file-validate packaging/desktop/dev.boreal.StoreQt.desktop
    fi
}
if command -v desktop-file-validate >/dev/null 2>&1; then
    run_step "Desktop entry validation (desktop-file-validate)" check_desktop_files
else
    record_skip "desktop-file-validate (tool not installed)"
fi

if command -v appstreamcli >/dev/null 2>&1; then
    run_step "AppStream MetaInfo validation (appstreamcli validate --no-net)" \
        appstreamcli validate --no-net packaging/desktop/dev.boreal.Store.metainfo.xml
else
    record_skip "appstreamcli validate (tool not installed)"
fi

check_xml_policies() {
    if [[ -f /usr/share/polkit-1/policyconfig-1.dtd ]]; then
        xmllint --nonet --noout \
            --dtdvalid /usr/share/polkit-1/policyconfig-1.dtd \
            packaging/polkit/dev.boreal.Helper1.policy
    else
        echo "WARN: /usr/share/polkit-1/policyconfig-1.dtd not found; running well-formedness check only."
        xmllint --nonet --noout packaging/polkit/dev.boreal.Helper1.policy
    fi
    xmllint --nonet --noout packaging/dbus/dev.boreal.Helper1.conf
}
if command -v xmllint >/dev/null 2>&1; then
    run_step "Polkit DTD & D-Bus XML validation (xmllint)" check_xml_policies
else
    record_skip "xmllint validation (tool not installed)"
fi

check_rpmspec() {
    rpmspec --parse packaging/boreal.spec >/dev/null
    local default_pkgs qt_pkgs default_count qt_count
    default_pkgs="$(rpmspec -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' packaging/boreal.spec)"
    qt_pkgs="$(rpmspec --with qt -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' packaging/boreal.spec)"
    default_count="$(wc -l <<<"${default_pkgs}")"
    qt_count="$(wc -l <<<"${qt_pkgs}")"

    echo "Default subpackages (${default_count}):"
    printf '%s\n' "${default_pkgs}" | sed 's/^/  /'
    echo "With --with qt subpackages (${qt_count}):"
    printf '%s\n' "${qt_pkgs}" | sed 's/^/  /'

    if [[ "${default_count}" -ne 6 ]]; then
        echo "ERROR: Expected 6 default subpackages, got ${default_count}" >&2
        return 1
    fi
    if [[ "${qt_count}" -ne 7 ]]; then
        echo "ERROR: Expected 7 subpackages with --with qt, got ${qt_count}" >&2
        return 1
    fi
}
if command -v rpmspec >/dev/null 2>&1; then
    run_step "RPM spec parse & 6/7 subpackage check (rpmspec)" check_rpmspec
else
    record_skip "rpmspec parse check (tool not installed)"
fi

# ------------------------------------------------------------------------------
# 9. Optional SELinux Policy Live Compilation
# ------------------------------------------------------------------------------
if [[ -f /usr/share/selinux/devel/Makefile ]]; then
    check_selinux_compile() {
        local tmpdir
        tmpdir="$(mktemp -d /tmp/boreal-selinux-verify.XXXXXX)"
        trap 'rm -rf "${tmpdir}"' RETURN
        cp packaging/selinux/boreal_helper.{te,fc,if} "${tmpdir}/"
        make -C "${tmpdir}" -f /usr/share/selinux/devel/Makefile boreal_helper.pp
        test -s "${tmpdir}/boreal_helper.pp"
    }
    run_step "SELinux policy compilation (boreal_helper.pp)" check_selinux_compile
else
    record_skip "SELinux policy compilation (/usr/share/selinux/devel/Makefile not installed)"
fi

# ------------------------------------------------------------------------------
# 10. Optional boreal-qt CMake Build
# ------------------------------------------------------------------------------
if [[ "${SKIP_QT}" -eq 1 ]]; then
    record_skip "Optional boreal-qt CMake build (--skip-qt)"
elif [[ ! -f frontends/boreal-qt/CMakeLists.txt ]]; then
    if [[ "${REQUIRE_QT}" -eq 1 ]]; then
        record_fail "Optional boreal-qt CMake build (frontends/boreal-qt/CMakeLists.txt missing)"
    else
        record_skip "Optional boreal-qt CMake build (frontends/boreal-qt/CMakeLists.txt not present)"
    fi
elif ! command -v cmake >/dev/null 2>&1 || ! pkg-config --exists Qt6Core Qt6Quick Qt6QuickControls2 Qt6DBus 2>/dev/null; then
    if [[ "${REQUIRE_QT}" -eq 1 ]]; then
        record_fail "Optional boreal-qt CMake build (cmake or Qt6 devel packages missing)"
    else
        record_skip "Optional boreal-qt CMake build (cmake or Qt6 devel packages not installed)"
    fi
else
    check_qt_build() {
        local qt_build_dir="${ROOT_DIR}/target/qt-verify-build"
        cmake -S frontends/boreal-qt -B "${qt_build_dir}" -DCMAKE_BUILD_TYPE=Release
        cmake --build "${qt_build_dir}" -j"$(nproc 2>/dev/null || echo 4)"
    }
    run_step "Optional boreal-qt CMake build" check_qt_build
fi

# ------------------------------------------------------------------------------
# Final Summary
# ------------------------------------------------------------------------------
printf "\n====================================================================\n"
printf "Boreal Verification Summary: %s passed, %s failed, %s skipped\n" \
    "${PASS_COUNT}" "${FAIL_COUNT}" "${SKIP_COUNT}"
printf "====================================================================\n"
for line in "${SUMMARY_LINES[@]}"; do
    printf "  %s\n" "${line}"
done

if [[ "${FAIL_COUNT}" -gt 0 ]]; then
    exit 1
fi
