#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Easy user-local installer for Boreal (no root required).
#
# Usage:
#   curl -fsSL https://github.com/Jrixalo/boreal/releases/latest/download/install.sh | bash
#   ./install.sh [--prefix DIR] [--version TAG] [--bundle PATH] [--uninstall]
#
# Installs into ~/.local by default. For system-wide installation with the
# privileged helper and SELinux policy, use the release RPMs instead.

set -euo pipefail

REPO="Jrixalo/boreal"
DEFAULT_TAG="v0.3.5"
PREFIX="${BOREAL_PREFIX:-$HOME/.local}"
TAG="${BOREAL_VERSION:-}"
BUNDLE=""
UNINSTALL=0

usage() {
    cat <<'EOF'
Boreal installer

Options:
  --prefix DIR     Install under DIR (default: ~/.local)
  --version TAG    Install a specific release tag (default: latest)
  --bundle PATH    Install from a locally downloaded release tarball
  --uninstall      Remove a previous user installation (keeps personal data)
  -h, --help       Show this help

Environment:
  BOREAL_PREFIX    Same as --prefix
  BOREAL_VERSION   Same as --version
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

note() {
    printf '==> %s\n' "$*"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix)
            [[ $# -ge 2 ]] || die "--prefix requires a directory"
            PREFIX="$2"
            shift 2
            ;;
        --version)
            [[ $# -ge 2 ]] || die "--version requires a tag"
            TAG="$2"
            shift 2
            ;;
        --bundle)
            [[ $# -ge 2 ]] || die "--bundle requires a file path"
            BUNDLE="$2"
            shift 2
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1"
            ;;
    esac
done

PREFIX="${PREFIX%/}"
[[ -n "$PREFIX" ]] || die "install prefix must not be empty"
BIN_DIR="$PREFIX/bin"
LIBEXEC_DIR="$PREFIX/libexec/boreal"
SHARE_DIR="$PREFIX/share"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
SYSTEMD_USER_DIR="$CONFIG_HOME/systemd/user"
DBUS_SESSION_DIR="$SHARE_DIR/dbus-1/services"

uninstall_boreal() {
    note "Removing Boreal from $PREFIX"
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user disable --now boreal-sync.timer >/dev/null 2>&1 || true
        systemctl --user stop boreald.service >/dev/null 2>&1 || true
    fi
    rm -f \
        "$BIN_DIR/boreal-gui" \
        "$BIN_DIR/boreal" \
        "$BIN_DIR/boreal-qt" \
        "$BIN_DIR/boreal-sync" \
        "$SYSTEMD_USER_DIR/boreald.service" \
        "$SYSTEMD_USER_DIR/boreal-sync.service" \
        "$SYSTEMD_USER_DIR/boreal-sync.timer" \
        "$DBUS_SESSION_DIR/dev.boreal.Store1.service" \
        "$SHARE_DIR/applications/dev.boreal.Store.desktop" \
        "$SHARE_DIR/applications/dev.boreal.StoreQt.desktop" \
        "$SHARE_DIR/metainfo/dev.boreal.Store.metainfo.xml" \
        "$SHARE_DIR/icons/hicolor/scalable/apps/dev.boreal.Store.svg" \
        "$SHARE_DIR/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg" \
        "$SHARE_DIR/boreal/cli-overlay.json" \
        "$SHARE_DIR/boreal/id-equivalences.json" \
        "$SHARE_DIR/boreal/vendor-apps.json"
    rm -rf \
        "$LIBEXEC_DIR" \
        "$SHARE_DIR/boreal/vendor.d" \
        "$SHARE_DIR/boreal/curated.d" \
        "$SHARE_DIR/boreal/locales"
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$SHARE_DIR/applications" 2>/dev/null || true
    fi
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user daemon-reload 2>/dev/null || true
    fi
    note "Boreal removed from $PREFIX. Personal app data/snapshots and state were preserved."
}

if [[ "$UNINSTALL" -eq 1 ]]; then
    uninstall_boreal
    exit 0
fi

detect_arch() {
    local machine
    machine="$(uname -m)"
    case "$machine" in
        x86_64|amd64) echo "x86_64" ;;
        aarch64|arm64) echo "aarch64" ;;
        *) die "unsupported architecture '$machine' (official bundles currently support x86_64)" ;;
    esac
}

fetch_url() {
    local url="$1" out="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$out" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$out" "$url"
    else
        die "curl or wget is required to download Boreal"
    fi
}

resolve_tag() {
    if [[ -n "$TAG" ]]; then
        if [[ "$TAG" == v* ]]; then
            echo "$TAG"
        else
            echo "v$TAG"
        fi
        return
    fi
    local api_out=""
    local tmp
    tmp="$(mktemp)"
    if command -v curl >/dev/null 2>&1 \
        && curl -fsSL --max-time 20 -o "$tmp" "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null; then
        api_out="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp" | head -n 1)"
    fi
    rm -f "$tmp"
    if [[ -n "$api_out" ]]; then
        echo "$api_out"
    else
        echo "$DEFAULT_TAG"
    fi
}

verify_checksum() {
    local file="$1" sums_file="$2"
    [[ -s "$sums_file" ]] || die "release checksum file is empty"
    local base expected actual
    base="$(basename "$file")"
    expected="$(awk -v f="$base" '$2 == f { print $1; exit }' "$sums_file")"
    [[ -n "$expected" ]] || die "no checksum found for $base"
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file" | awk '{print $1}')"
    else
        die "sha256sum is required to verify the download"
    fi
    [[ "$expected" == "$actual" ]] || die "SHA-256 checksum mismatch for $base"
}

ARCH="$(detect_arch)"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/boreal-install.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT
TARBALL=""

if [[ -n "$BUNDLE" ]]; then
    [[ -f "$BUNDLE" ]] || die "bundle not found: $BUNDLE"
    TARBALL="$BUNDLE"
    note "Installing Boreal from local bundle $(basename "$BUNDLE")"
else
    if [[ -z "$TAG" && -n "${BOREAL_VERSION:-}" ]]; then
        TAG="$BOREAL_VERSION"
    fi
    RESOLVED_TAG="$(resolve_tag)"
    VERSION_NO_V="${RESOLVED_TAG#v}"
    ASSET="boreal-${VERSION_NO_V}-linux-${ARCH}.tar.gz"
    BASE_URL="https://github.com/${REPO}/releases/download/${RESOLVED_TAG}"
    note "Downloading Boreal ${RESOLVED_TAG} for Linux ${ARCH}…"
    TARBALL="$TMP_DIR/$ASSET"
    SHA_FILE="$TMP_DIR/SHA256SUMS"
    fetch_url "${BASE_URL}/${ASSET}" "$TARBALL" || die "could not download ${BASE_URL}/${ASSET}"
    fetch_url "${BASE_URL}/SHA256SUMS" "$SHA_FILE" || die "could not download ${BASE_URL}/SHA256SUMS"
    note "Verifying SHA-256 checksum…"
    verify_checksum "$TARBALL" "$SHA_FILE"
fi

note "Extracting release bundle…"
tar -xzf "$TARBALL" -C "$TMP_DIR"
ROOT=""
for d in "$TMP_DIR"/boreal-*-linux-*; do
    if [[ -d "$d" ]]; then
        ROOT="$d"
        break
    fi
done
[[ -n "$ROOT" && -d "$ROOT" ]] || die "release bundle has an unexpected layout"
[[ -x "$ROOT/bin/boreal-gui" && -x "$ROOT/bin/boreal" ]] || die "release bundle is missing Boreal binaries"

note "Installing Boreal into $PREFIX (no root required)…"
mkdir -p \
    "$BIN_DIR" \
    "$LIBEXEC_DIR" \
    "$SHARE_DIR/applications" \
    "$SHARE_DIR/metainfo" \
    "$SHARE_DIR/icons/hicolor/scalable/apps" \
    "$SHARE_DIR/icons/hicolor/symbolic/apps" \
    "$SHARE_DIR/boreal/vendor.d" \
    "$SHARE_DIR/boreal/curated.d" \
    "$SHARE_DIR/boreal/locales" \
    "$SYSTEMD_USER_DIR" \
    "$DBUS_SESSION_DIR"

install -m 0755 "$ROOT/bin/boreal-gui" "$BIN_DIR/boreal-gui"
install -m 0755 "$ROOT/bin/boreal" "$BIN_DIR/boreal"
if [[ -x "$ROOT/bin/boreal-qt" ]]; then
    install -m 0755 "$ROOT/bin/boreal-qt" "$BIN_DIR/boreal-qt"
fi
install -m 0755 "$ROOT/libexec/boreal/boreald" "$LIBEXEC_DIR/boreald"
install -m 0755 "$ROOT/libexec/boreal/boreal-sync" "$LIBEXEC_DIR/boreal-sync"
ln -sfn ../libexec/boreal/boreal-sync "$BIN_DIR/boreal-sync"

cp -R "$ROOT/share/boreal/." "$SHARE_DIR/boreal/"
install -m 0644 "$ROOT/share/metainfo/dev.boreal.Store.metainfo.xml" "$SHARE_DIR/metainfo/dev.boreal.Store.metainfo.xml"
install -m 0644 "$ROOT/share/icons/hicolor/scalable/apps/dev.boreal.Store.svg" "$SHARE_DIR/icons/hicolor/scalable/apps/dev.boreal.Store.svg"
install -m 0644 "$ROOT/share/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg" "$SHARE_DIR/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg"

sed -e "s|/usr/bin/boreal-gui|$BIN_DIR/boreal-gui|g" \
    "$ROOT/share/applications/dev.boreal.Store.desktop" \
    > "$SHARE_DIR/applications/dev.boreal.Store.desktop"
chmod 0644 "$SHARE_DIR/applications/dev.boreal.Store.desktop"

if [[ -f "$ROOT/share/applications/dev.boreal.StoreQt.desktop" ]]; then
    sed -e "s|/usr/bin/boreal-qt|$BIN_DIR/boreal-qt|g" \
        "$ROOT/share/applications/dev.boreal.StoreQt.desktop" \
        > "$SHARE_DIR/applications/dev.boreal.StoreQt.desktop"
    chmod 0644 "$SHARE_DIR/applications/dev.boreal.StoreQt.desktop"
fi

sed -e "s|/usr/libexec/boreald|$LIBEXEC_DIR/boreald|g" \
    "$ROOT/systemd/user/boreald.service" \
    > "$SYSTEMD_USER_DIR/boreald.service"
sed -e "s|/usr/libexec/boreal-sync|$LIBEXEC_DIR/boreal-sync|g" \
    "$ROOT/systemd/user/boreal-sync.service" \
    > "$SYSTEMD_USER_DIR/boreal-sync.service"
install -m 0644 "$ROOT/systemd/user/boreal-sync.timer" "$SYSTEMD_USER_DIR/boreal-sync.timer"
chmod 0644 "$SYSTEMD_USER_DIR/boreald.service" "$SYSTEMD_USER_DIR/boreal-sync.service"

sed -e "s|/usr/libexec/boreald|$LIBEXEC_DIR/boreald|g" \
    "$ROOT/dbus/dev.boreal.Store1.service" \
    > "$DBUS_SESSION_DIR/dev.boreal.Store1.service"
chmod 0644 "$DBUS_SESSION_DIR/dev.boreal.Store1.service"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$SHARE_DIR/applications" 2>/dev/null || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f "$SHARE_DIR/icons/hicolor" 2>/dev/null || true
fi
if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
fi

printf '\nBoreal is installed in %s.\n\n' "$PREFIX"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        printf 'Add Boreal to your PATH (for example in ~/.bashrc):\n'
        printf '  export PATH="%s:$PATH"\n\n' "$BIN_DIR"
        ;;
esac
printf 'Next steps:\n'
printf '  1. Build your software catalog:  %s/boreal sync\n' "$BIN_DIR"
printf '  2. Open the store:              %s/boreal-gui\n' "$BIN_DIR"
printf '\nOptional: refresh your catalog automatically in the background:\n'
printf '  systemctl --user enable --now boreal-sync.timer\n'
printf '\nUninstall anytime with:\n'
printf '  curl -fsSL https://github.com/%s/releases/latest/download/install.sh | bash -s -- --uninstall\n' "$REPO"
