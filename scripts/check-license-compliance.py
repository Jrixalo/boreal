#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
"""Check SPDX headers, Cargo dependency licenses, and THIRD-PARTY-NOTICES.md.

Usage:
  scripts/check-license-compliance.py --check   # verify everything (default)
  scripts/check-license-compliance.py --write   # regenerate THIRD-PARTY-NOTICES.md
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICES = ROOT / "THIRD-PARTY-NOTICES.md"
DATA_LICENSES = ROOT / "data" / "third-party-licenses.json"
DOCUMENT_VERSION = "1.0"
LAST_UPDATED = "2026-12-23"

SYSTEM_LIBRARIES = [
    (
        "gtk4",
        "LGPL-2.0-or-later AND LGPL-2.1-or-later AND Apache-2.0 AND CC0-1.0 AND MIT AND MIT-open-group AND HPND-sell-variant AND GPL-2.0-or-later AND GPL-3.0-or-later AND OFL-1.1",
        "Dynamically linked system library (Fedora 45 gtk4 package metadata shown; other distributions may vary).",
    ),
    (
        "libadwaita",
        "LGPL-2.1-or-later AND MIT",
        "Dynamically linked system library (Fedora 45 libadwaita package metadata shown; other distributions may vary).",
    ),
    (
        "flatpak",
        "LGPL-2.1-or-later",
        "Dynamically linked/used system runtime (Flatpak CLI and libraries; distribution package metadata).",
    ),
    (
        "sqlite",
        "blessing",
        "Dynamically linked system library (SQLite public-domain blessing; distribution package metadata).",
    ),
    (
        "libwebp",
        "Apache-2.0 AND BSD-3-Clause WITH Google-Patent-WebM AND BSD-3-Clause AND FSFULLRWD",
        "Dynamically linked system library (Fedora 45 libwebp package metadata shown; other distributions may vary).",
    ),
    (
        "glycin-loaders",
        "(MPL-2.0 OR LGPL-2.1-or-later) AND Apache-2.0 WITH LLVM-exception AND BSD-3-Clause AND CC0-1.0 AND GPL-3.0-or-later AND IJG AND ISC AND MIT AND Unicode-3.0 AND Unicode-DFS-2016 AND (0BSD OR MIT OR Apache-2.0) AND (Apache-2.0 OR MIT) AND (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND (BSD-2-Clause OR Apache-2.0 OR MIT) AND (BSD-3-Clause OR Apache-2.0) AND (MIT OR Apache-2.0 OR Zlib) AND (Unlicense OR MIT)",
        "System image loader runtime (Fedora 45 glycin-loaders package metadata shown; not bundled by Boreal).",
    ),
    (
        "appstream",
        "GPL-2.0-or-later AND LGPL-2.1-or-later",
        "Build-time validation tool and system library (Fedora 45 appstream package metadata shown; not bundled by Boreal).",
    ),
]
COPYRIGHT_TAG = "SPDX-FileCopyrightText: 2026 Jrixalo"
GPL_TAG = "SPDX-License-Identifier: GPL-3.0-or-later"
METADATA_FILE = "packaging/desktop/dev.boreal.Store.metainfo.xml"
METADATA_TAG = "SPDX-License-Identifier: CC0-1.0"
SKIP_DIRS = {".git", "target", "dist", ".claude", "__pycache__"}
SPDX_EXEMPT = {"LICENSE", "Cargo.lock"}

# Permissive licenses compatible with distribution alongside GPL-3.0-or-later.
ALLOWED_LICENSES = {
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSL-1.0",
    "CC0-1.0",
    "CDLA-Permissive-2.0",
    "ISC",
    "MIT",
    "MIT-0",
    "MPL-2.0",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "Unlicense",
    "Zlib",
}
ALLOWED_WITH = {("Apache-2.0", "LLVM-exception")}
KNOWN_DISALLOWED = {
    "AGPL-3.0-only",
    "AGPL-3.0-or-later",
    "GPL-2.0-only",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "LGPL-2.0-or-later",
    "LGPL-2.1-or-later",
    "LGPL-3.0-or-later",
}


def first_party_files() -> list[str]:
    files: list[str] = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for name in sorted(filenames):
            files.append((Path(dirpath) / name).relative_to(ROOT).as_posix())
    return files


def check_spdx(files: list[str]) -> list[str]:
    errors: list[str] = []
    checked = 0
    for rel in files:
        if rel in SPDX_EXEMPT:
            continue
        path = ROOT / rel
        if rel.endswith((".json", ".png", ".svg")):
            side = ROOT / (rel + ".license")
            if not side.is_file():
                errors.append(f"{rel}: missing SPDX sidecar {rel}.license")
                continue
            text = side.read_text(encoding="utf-8", errors="ignore")
            if COPYRIGHT_TAG not in text or GPL_TAG not in text:
                errors.append(f"{rel}.license: missing copyright or GPL-3.0-or-later tag")
            checked += 1
            continue
        if rel.endswith(".license"):
            text = path.read_text(encoding="utf-8", errors="ignore")
            if COPYRIGHT_TAG not in text or GPL_TAG not in text:
                errors.append(f"{rel}: missing copyright or GPL-3.0-or-later tag")
            checked += 1
            continue
        try:
            raw = path.read_bytes()
        except OSError as err:
            errors.append(f"{rel}: cannot read: {err}")
            continue
        if b"\x00" in raw[:400]:
            continue
        text = raw.decode("utf-8", errors="ignore")
        if COPYRIGHT_TAG not in text:
            errors.append(f"{rel}: missing '{COPYRIGHT_TAG}'")
        ids = re.findall(r"SPDX-License-Identifier:\s*([^\s*]+)", text)
        expected = METADATA_TAG if rel == METADATA_FILE else GPL_TAG
        if expected not in text:
            errors.append(f"{rel}: missing '{expected}'")
        if rel != "scripts/check-license-compliance.py":
            extra = sorted({i for i in ids if not i.endswith("-->")} - {expected.split(": ")[1]})
            if extra:
                errors.append(f"{rel}: unexpected SPDX license identifiers {extra}")
        checked += 1
    print(f"SPDX/copyright headers: {checked} files/sidecars checked, {len(errors)} error(s)")
    return errors


class ExpressionParser:
    def __init__(self, expr: str):
        self.expr = expr.replace("/", " OR ")
        self.tokens = re.findall(r"\(|\)|AND|OR|WITH|[A-Za-z0-9][A-Za-z0-9.+-]*", self.expr)
        self.pos = 0

    def peek(self) -> str | None:
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def take(self) -> str:
        tok = self.peek()
        if tok is None:
            raise ValueError(f"unexpected end of license expression '{self.expr}'")
        self.pos += 1
        return tok

    def parse(self) -> bool:
        if not self.tokens:
            raise ValueError("empty license expression")
        value = self.parse_or()
        if self.peek() is not None:
            raise ValueError(f"unexpected token '{self.peek()}' in '{self.expr}'")
        return value

    def parse_or(self) -> bool:
        left = self.parse_and()
        while self.peek() == "OR":
            self.take()
            right = self.parse_and()
            left = left or right
        return left

    def parse_and(self) -> bool:
        left = self.parse_atom()
        while self.peek() == "AND":
            self.take()
            right = self.parse_atom()
            left = left and right
        return left

    def parse_atom(self) -> bool:
        tok = self.take()
        if tok == "(":
            value = self.parse_or()
            if self.take() != ")":
                raise ValueError(f"unbalanced parentheses in '{self.expr}'")
            return value
        if tok in ("AND", "OR", "WITH", ")"):
            raise ValueError(f"unexpected token '{tok}' in '{self.expr}'")
        if tok in ALLOWED_LICENSES:
            value = True
        elif tok in KNOWN_DISALLOWED:
            value = False
        else:
            raise ValueError(f"unrecognized license identifier '{tok}' in '{self.expr}'")
        if self.peek() == "WITH":
            self.take()
            exception = self.take()
            if (tok, exception) not in ALLOWED_WITH:
                if tok not in ALLOWED_LICENSES and tok not in KNOWN_DISALLOWED:
                    raise ValueError(f"unrecognized license '{tok}' in '{self.expr}'")
                value = False
        return value


def cargo_metadata() -> dict:
    proc = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"cargo metadata --locked failed: {proc.stderr.strip()}")
    return json.loads(proc.stdout)


def dependency_rows(meta: dict) -> list[tuple[str, str, str, str]]:
    workspace = set(meta["workspace_members"])
    rows: list[tuple[str, str, str, str]] = []
    for pkg in meta["packages"]:
        if pkg["id"] in workspace:
            continue
        license_expr = (pkg.get("license") or "").strip()
        if not license_expr:
            raise ValueError(f"{pkg['name']} {pkg['version']}: no declared license")
        source = pkg.get("source") or ""
        if "crates.io" in source:
            source_label = "crates.io"
        elif source:
            source_label = source
        else:
            source_label = "unknown"
        rows.append((pkg["name"], pkg["version"], license_expr, source_label))
    rows.sort(key=lambda r: (r[0].lower(), r[1]))
    return rows


def render_notices(rows: list[tuple[str, str, str, str]]) -> str:
    mpl = sorted({r[0] for r in rows if "MPL-2.0" in r[2]})
    lines = [
        f"<!-- {COPYRIGHT_TAG} -->",
        f"<!-- {GPL_TAG} -->",
        "",
        "# Third-Party Notices",
        "",
        f"**Document version:** {DOCUMENT_VERSION}",
        f"**Last updated:** {LAST_UPDATED}",
        "",
        "Boreal is licensed under GPL-3.0-or-later (see LICENSE and COPYRIGHT). This",
        "file records third-party components used by Boreal. The Rust dependency table",
        "and structured explorer data (`data/third-party-licenses.json`) are generated",
        "from Cargo.lock via `cargo metadata --locked`; regenerate with",
        "`./scripts/check-license-compliance.py --write` and verify with",
        "`./scripts/check-license-compliance.py --check` (also run by",
        "`scripts/verify-all.sh`).",
        "",
        f"## Rust dependencies ({len(rows)} packages)",
        "",
        "| Crate | Version | Declared license | Source |",
        "| --- | --- | --- | --- |",
    ]
    for name, version, license_expr, source in rows:
        safe_name = name.replace("|", "\\|")
        safe_license = license_expr.replace("|", "\\|")
        lines.append(f"| `{safe_name}` | {version} | `{safe_license}` | {source} |")
    lines += [
        "",
        "## System libraries",
        "",
        "Release builds dynamically link distribution-provided system libraries rather",
        "than bundling them, including GTK 4, libadwaita, Flatpak, SQLite, libwebp,",
        "glycin/glycin-gtk4, AppStream, GLib/GIO, and related libraries required by",
        "`packaging/boreal.spec`. They remain separate works under their own licenses",
        "(for example LGPL-2.1-or-later for GTK/libadwaita/Flatpak, public-domain SQLite,",
        "BSD/Apache libwebp, MPL-2.0/LGPL glycin, and other licenses as declared by the",
        "installed distribution packages). Exact versions and license texts come from",
        "the distribution's package metadata; they are not relicensed by Boreal.",
        "",
        "## First-party data and metadata",
        "",
        "- `packaging/desktop/dev.boreal.Store.metainfo.xml` is licensed under CC0-1.0 as",
        "  declared in that file.",
        "- First-party catalog, curated, and locale data in `data/` is licensed under",
        "  GPL-3.0-or-later with the rest of Boreal.",
        "- Catalog entries reference third-party application names, package names, icons,",
        "  and descriptions for identification; those names and marks belong to their",
        "  respective owners (see TRADEMARK.md).",
        "",
        "## Notes",
        "",
        "- No vendored third-party source code is present in this repository.",
    ]
    if mpl:
        names = ", ".join(f"`{n}`" for n in mpl)
        lines.append(
            f"- MPL-2.0 components ({names}) remain under MPL-2.0; their source is available"
        )
        lines.append(
            "  from crates.io and their notices are preserved. Any modification to an MPL-2.0"
        )
        lines.append("  component must keep its source available under MPL-2.0.")
    lines += [
        "- Dependency license expressions with alternatives (for example",
        "  `MIT OR Apache-2.0 OR LGPL-2.1-or-later`) are used under a permitted alternative;",
        "  the table records the declared expression from Cargo metadata.",
        "",
    ]
    return "\n".join(lines)


def collect_license_files(pkg: dict) -> list[tuple[str, str]]:
    manifest = pkg.get("manifest_path")
    if not manifest:
        return []
    root = Path(manifest).parent
    candidates: list[Path] = []
    license_file = pkg.get("license_file")
    if license_file:
        candidates.append(root / license_file)
    try:
        entries = sorted(root.iterdir(), key=lambda p: p.name)
    except OSError:
        entries = []
    for path in entries:
        name = path.name.upper()
        if name.startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
            candidates.append(path)
    files: list[tuple[str, str]] = []
    seen: set[Path] = set()
    for path in candidates:
        try:
            resolved = path.resolve()
        except OSError:
            continue
        if resolved in seen or not path.is_file():
            continue
        seen.add(resolved)
        try:
            if path.stat().st_size > 2 * 1024 * 1024:
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        files.append((path.name, text))
    return files


def build_license_data(
    meta: dict, rows: list[tuple[str, str, str, str]]
) -> tuple[dict, list[str]]:
    errors: list[str] = []
    workspace = set(meta["workspace_members"])
    nodes = {
        n["id"]: n for n in meta.get("resolve", {}).get("nodes", [])
    }
    direct_ids: set[str] = set()
    for member in workspace:
        node = nodes.get(member)
        if not node:
            continue
        for dep in node.get("deps", []):
            direct_ids.add(dep.get("pkg", ""))
    workspace_pkgs = [p for p in meta["packages"] if p["id"] not in workspace]
    by_key = {(p["name"], p["version"]): p for p in workspace_pkgs}

    license_texts: dict[str, str] = {}
    packages: list[dict] = []
    for name, version, license_expr, source_label in rows:
        pkg = by_key.get((name, version))
        if not pkg:
            errors.append(f"{name} {version}: missing from cargo metadata packages")
            continue
        license_files = collect_license_files(pkg)
        text_ids: list[str] = []
        notices: set[str] = set()
        for _fname, raw in license_files:
            text = raw.replace("\r\n", "\n").replace("\r", "\n").strip()
            if not text:
                continue
            digest = hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]
            license_texts.setdefault(digest, text)
            text_ids.append(digest)
            for line in text.splitlines():
                stripped = line.strip()
                low = stripped.lower()
                if (
                    "copyright" in low
                    or "©" in stripped
                    or low.startswith("required notice:")
                ) and len(stripped) <= 400:
                    notices.add(stripped)
        upstream = None
        for key in ("repository", "homepage"):
            value = (pkg.get(key) or "").strip()
            if value.startswith("https://") and not any(c.isspace() for c in value):
                upstream = value
                break
        source_url = None
        if source_label == "crates.io":
            source_url = f"https://crates.io/crates/{name}/{version}"
        if "MPL-2.0" in license_expr:
            source_availability = (
                "MPL-2.0 source is available from crates.io and the upstream repository; "
                "modifications to MPL-2.0 files must remain available under MPL-2.0."
            )
        elif source_label == "crates.io":
            source_availability = "Crate source and package are published on crates.io."
        else:
            source_availability = f"Source listed as: {source_label}."
        notes = ""
        if not text_ids:
            notes = (
                "Crate package does not include a license file; declared licence "
                "expression and upstream/source links are provided instead."
            )
        packages.append(
            {
                "name": name,
                "version": version,
                "license": license_expr,
                "dependency_kind": "direct"
                if pkg.get("id") in direct_ids
                else "transitive",
                "bundled": True,
                "upstream_url": upstream,
                "source_url": source_url,
                "source_availability": source_availability,
                "license_text_ids": sorted(set(text_ids)),
                "copyright_notices": sorted(notices),
                "notes": notes,
            }
        )

    for name, license_expr, notes in SYSTEM_LIBRARIES:
        packages.append(
            {
                "name": name,
                "version": "distribution-provided",
                "license": license_expr,
                "dependency_kind": "system",
                "bundled": False,
                "upstream_url": None,
                "source_url": None,
                "source_availability": (
                    "Provided dynamically by the system distribution; not bundled in "
                    "Boreal artifacts. See distribution package metadata for exact version "
                    "and license texts."
                ),
                "license_text_ids": [],
                "copyright_notices": [],
                "notes": notes,
            }
        )
    packages.sort(key=lambda p: (p["name"].lower(), p["version"], p["dependency_kind"]))
    data = {
        "schema_version": 1,
        "document_version": DOCUMENT_VERSION,
        "last_updated": LAST_UPDATED,
        "generated_from": (
            "Cargo.lock via `cargo metadata --locked`; system library entries from "
            "Fedora 45 package metadata"
        ),
        "packages": packages,
        "license_texts": dict(sorted(license_texts.items())),
    }
    return data, errors


def check_dependencies(meta: dict) -> tuple[list[str], list[tuple[str, str, str, str]]]:
    errors: list[str] = []
    workspace = set(meta["workspace_members"])
    for pkg in meta["packages"]:
        if pkg["id"] not in workspace:
            continue
        if pkg.get("license") != "GPL-3.0-or-later":
            errors.append(
                f"workspace package {pkg['name']} license is {pkg.get('license')!r}, expected 'GPL-3.0-or-later'"
            )
    try:
        rows = dependency_rows(meta)
    except ValueError as err:
        errors.append(str(err))
        rows = []
    for name, version, license_expr, _source in rows:
        try:
            if not ExpressionParser(license_expr).parse():
                errors.append(f"{name} {version}: license '{license_expr}' has no allowed choice")
        except ValueError as err:
            errors.append(f"{name} {version}: {err}")
    print(f"Dependency licenses: {len(rows)} packages checked, {len(errors)} error(s)")
    return errors, rows


def main() -> int:
    write_mode = "--write" in sys.argv[1:]
    if any(arg not in ("--check", "--write") for arg in sys.argv[1:]):
        print("usage: check-license-compliance.py [--check|--write]", file=sys.stderr)
        return 2
    errors: list[str] = []
    errors += check_spdx(first_party_files())
    try:
        meta = cargo_metadata()
    except RuntimeError as err:
        errors.append(str(err))
        meta = None
    if meta is not None:
        dep_errors, rows = check_dependencies(meta)
        errors += dep_errors
        rendered = render_notices(rows)
        license_data, data_errors = build_license_data(meta, rows)
        errors += data_errors
        rendered_json = json.dumps(license_data, indent=2, ensure_ascii=False) + "\n"
        if write_mode:
            NOTICES.write_text(rendered, encoding="utf-8")
            DATA_LICENSES.parent.mkdir(parents=True, exist_ok=True)
            DATA_LICENSES.write_text(rendered_json, encoding="utf-8")
            print(f"Wrote {NOTICES.relative_to(ROOT)}")
            print(f"Wrote {DATA_LICENSES.relative_to(ROOT)}")
        else:
            if not NOTICES.is_file():
                errors.append("THIRD-PARTY-NOTICES.md is missing; run --write")
            elif NOTICES.read_text(encoding="utf-8") != rendered:
                errors.append(
                    "THIRD-PARTY-NOTICES.md is out of date; run scripts/check-license-compliance.py --write"
                )
            else:
                print("THIRD-PARTY-NOTICES.md matches Cargo.lock dependency metadata")
            if not DATA_LICENSES.is_file():
                errors.append("data/third-party-licenses.json is missing; run --write")
            elif DATA_LICENSES.read_text(encoding="utf-8") != rendered_json:
                errors.append(
                    "data/third-party-licenses.json is out of date; run scripts/check-license-compliance.py --write"
                )
            else:
                print("data/third-party-licenses.json matches dependency notices")
    if errors:
        print("\nLicense compliance errors:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print("License compliance checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
