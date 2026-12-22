#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the binary release bundle + SHA256SUMS uploaded to GitHub Releases.
# Run after `cargo build --release --workspace` (and optionally `make -f packaging/Makefile qt`).

set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)}"
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || echo 0)}"
export SOURCE_DATE_EPOCH
ARCH="$(uname -m)"
case "$ARCH" in
    x86_64|amd64) ARCH="x86_64" ;;
    aarch64|arm64) ARCH="aarch64" ;;
    *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;;
esac

for bin in boreal-gui boreal boreald boreal-sync; do
    if [[ ! -x "target/release/$bin" ]]; then
        echo "ERROR: target/release/$bin is missing; run 'cargo build --release --workspace' first." >&2
        exit 1
    fi
done

DIST_DIR="$ROOT_DIR/dist"
STAGE_PARENT="$ROOT_DIR/target/release-bundle"
STAGE_NAME="boreal-${VERSION}-linux-${ARCH}"
STAGE="$STAGE_PARENT/$STAGE_NAME"
OUT_TAR="$DIST_DIR/${STAGE_NAME}.tar.gz"

rm -rf "$STAGE"
mkdir -p \
    "$DIST_DIR" \
    "$STAGE/bin" \
    "$STAGE/libexec/boreal" \
    "$STAGE/share/boreal/vendor.d" \
    "$STAGE/share/boreal/curated.d" \
    "$STAGE/share/boreal/locales" \
    "$STAGE/share/applications" \
    "$STAGE/share/metainfo" \
    "$STAGE/share/icons/hicolor/scalable/apps" \
    "$STAGE/share/icons/hicolor/symbolic/apps" \
    "$STAGE/systemd/user" \
    "$STAGE/dbus"

install -m 0755 target/release/boreal-gui "$STAGE/bin/boreal-gui"
install -m 0755 target/release/boreal "$STAGE/bin/boreal"
if [[ -x target/qt-build/boreal-qt ]]; then
    install -m 0755 target/qt-build/boreal-qt "$STAGE/bin/boreal-qt"
    cp packaging/desktop/dev.boreal.StoreQt.desktop "$STAGE/share/applications/dev.boreal.StoreQt.desktop"
fi
install -m 0755 target/release/boreald "$STAGE/libexec/boreal/boreald"
install -m 0755 target/release/boreal-sync "$STAGE/libexec/boreal/boreal-sync"

cp data/cli-overlay.json "$STAGE/share/boreal/cli-overlay.json"
cp data/id-equivalences.json "$STAGE/share/boreal/id-equivalences.json"
cp data/vendor-apps.json "$STAGE/share/boreal/vendor-apps.json"
cp -R data/curated.d/. "$STAGE/share/boreal/curated.d/"
cp -R packaging/vendor.d/. "$STAGE/share/boreal/vendor.d/"
cp -R data/locales/. "$STAGE/share/boreal/locales/"

cp packaging/desktop/dev.boreal.Store.desktop "$STAGE/share/applications/dev.boreal.Store.desktop"
cp packaging/desktop/dev.boreal.Store.metainfo.xml "$STAGE/share/metainfo/dev.boreal.Store.metainfo.xml"
cp packaging/desktop/icons/dev.boreal.Store.svg "$STAGE/share/icons/hicolor/scalable/apps/dev.boreal.Store.svg"
cp packaging/desktop/icons/dev.boreal.Store-symbolic.svg "$STAGE/share/icons/hicolor/symbolic/apps/dev.boreal.Store-symbolic.svg"

cp packaging/systemd/user/boreald.service "$STAGE/systemd/user/boreald.service"
cp packaging/systemd/user/boreal-sync.service "$STAGE/systemd/user/boreal-sync.service"
cp packaging/systemd/user/boreal-sync.timer "$STAGE/systemd/user/boreal-sync.timer"
cp packaging/dbus/dev.boreal.Store1.service "$STAGE/dbus/dev.boreal.Store1.service"
cp LICENSE "$STAGE/LICENSE"
cp COPYRIGHT "$STAGE/COPYRIGHT"
cp THIRD-PARTY-NOTICES.md "$STAGE/THIRD-PARTY-NOTICES.md"
cp PRIVACY.md "$STAGE/PRIVACY.md"
cp TERMS.md "$STAGE/TERMS.md"
cp DISCLAIMER.md "$STAGE/DISCLAIMER.md"
cp TRADEMARK.md "$STAGE/TRADEMARK.md"
cp SECURITY.md "$STAGE/SECURITY.md"

tar --sort=name --mtime="@${SOURCE_DATE_EPOCH}" --owner=0 --group=0 --numeric-owner \
    -cf - -C "$STAGE_PARENT" "$STAGE_NAME" | gzip -n -9 > "$OUT_TAR"
cp install.sh "$DIST_DIR/install.sh"
chmod 0755 "$DIST_DIR/install.sh"
(
    cd "$DIST_DIR"
    sha256sum "${STAGE_NAME}.tar.gz" install.sh > SHA256SUMS
)
printf '\nRelease assets ready in %s:\n' "$DIST_DIR"
ls -lh "$OUT_TAR" "$DIST_DIR/install.sh" "$DIST_DIR/SHA256SUMS"
