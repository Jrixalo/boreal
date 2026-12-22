#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
"""Source provenance and release integrity checks for Boreal.

Usage:
  scripts/release-provenance.py make-source [REF] [OUTDIR]
  scripts/release-provenance.py verify-metadata
  scripts/release-provenance.py verify-dist [DIST_DIR]
"""

from __future__ import annotations

import gzip
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def fail(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    raise SystemExit(1)


def run(cmd: list[str], cwd: Path = ROOT, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, check=check)


def cargo_version() -> str:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version = "([^"]+)"', text)
    if not match:
        fail("cannot find [workspace.package] version in Cargo.toml")
    return match.group(1)


def git(args: list[str]) -> str:
    return subprocess.check_output(["git", *args], cwd=ROOT).decode().strip()


def source_archive_bytes(ref: str, version: str) -> bytes:
    tar_bytes = subprocess.check_output(
        ["git", "archive", "--format=tar", f"--prefix=boreal-{version}/", ref],
        cwd=ROOT,
    )
    out = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=out, compresslevel=9, mtime=0) as gz:
        gz.write(tar_bytes)
    return out.getvalue()


def verify_metadata() -> None:
    version = cargo_version()
    errors: list[str] = []

    spec_version = re.search(
        r"(?m)^Version:\s*(\S+)", (ROOT / "packaging/boreal.spec").read_text(encoding="utf-8")
    )
    if not spec_version or spec_version.group(1) != version:
        errors.append("packaging/boreal.spec Version does not match Cargo.toml")

    install_text = (ROOT / "install.sh").read_text(encoding="utf-8")
    if f'DEFAULT_TAG="v{version}"' not in install_text:
        errors.append("install.sh DEFAULT_TAG does not match Cargo.toml")

    cmake_text = (ROOT / "frontends/boreal-qt/CMakeLists.txt").read_text(encoding="utf-8")
    if not re.search(rf"(?m)^\s*VERSION\s+{re.escape(version)}\s*$", cmake_text):
        errors.append("frontends/boreal-qt/CMakeLists.txt VERSION does not match Cargo.toml")

    metainfo_text = (
        ROOT / "packaging/desktop/dev.boreal.Store.metainfo.xml"
    ).read_text(encoding="utf-8")
    release_match = re.search(r'<release version="([^"]+)"', metainfo_text)
    if not release_match or release_match.group(1) != version:
        errors.append("latest AppStream release version does not match Cargo.toml")

    meta_proc = run(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], check=False)
    if meta_proc.returncode != 0:
        errors.append(f"cargo metadata --locked failed: {meta_proc.stderr.strip()}")
    else:
        meta = json.loads(meta_proc.stdout)
        for pkg in meta["packages"]:
            if pkg["version"] != version:
                errors.append(
                    f"workspace package {pkg['name']} version {pkg['version']} != {version}"
                )

    lock_text = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
    try:
        import tomllib

        lock = tomllib.loads(lock_text)
        workspace_names = {
            "boreal-appstream",
            "boreal-backends",
            "boreal-cli",
            "boreal-core",
            "boreal-gui",
            "boreal-helper",
            "boreal-media",
            "boreald",
        }
        for pkg in lock.get("package", []):
            if pkg.get("name") in workspace_names and pkg.get("version") != version:
                errors.append(f"Cargo.lock {pkg.get('name')} version does not match {version}")
    except Exception as err:  # pragma: no cover - fallback for older Python
        if f'version = "{version}"' not in lock_text:
            errors.append(f"Cargo.lock does not reference version {version}: {err}")

    if (ROOT / ".git").exists():
        first = hashlib.sha256(source_archive_bytes("HEAD", version)).hexdigest()
        second = hashlib.sha256(source_archive_bytes("HEAD", version)).hexdigest()
        if first != second:
            errors.append("git archive output is not deterministic across repeated runs")
        else:
            print(f"Deterministic git source archive for HEAD {git(['rev-parse', '--short', 'HEAD'])}: sha256 {first}")

    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        raise SystemExit(1)
    print(f"Version metadata consistent: {version}")


def make_source(args: list[str]) -> None:
    ref = args[0] if args else "HEAD"
    outdir = Path(args[1]) if len(args) > 1 else ROOT / "dist" / "source"
    outdir.mkdir(parents=True, exist_ok=True)
    commit = git(["rev-parse", f"{ref}^{{commit}}"])
    tree = git(["rev-parse", f"{ref}^{{tree}}"])
    cargo_toml = subprocess.check_output(["git", "show", f"{ref}:Cargo.toml"], cwd=ROOT).decode()
    match = re.search(r'(?m)^version = "([^"]+)"', cargo_toml)
    if not match:
        fail(f"cannot find version in Cargo.toml at {ref}")
    version = match.group(1)
    archive_name = f"boreal-{version}.tar.gz"
    data = source_archive_bytes(commit, version)
    archive_path = outdir / archive_name
    archive_path.write_bytes(data)
    digest = hashlib.sha256(data).hexdigest()
    epoch = int(git(["show", "-s", "--format=%ct", commit]))
    provenance = {
        "project": "boreal",
        "version": version,
        "ref": ref,
        "commit": commit,
        "tree": tree,
        "source_archive": archive_name,
        "sha256": digest,
        "source_date_epoch": epoch,
    }
    prov_path = outdir / f"boreal-{version}.provenance.json"
    prov_path.write_text(json.dumps(provenance, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Wrote {archive_path} ({len(data)} bytes)")
    print(f"SHA-256: {digest}")
    print(f"Wrote {prov_path}")


def verify_dist(args: list[str]) -> None:
    version = cargo_version()
    dist = Path(args[0]) if args else ROOT / "dist"
    errors: list[str] = []
    sums_path = dist / "SHA256SUMS"
    if not sums_path.is_file():
        fail(f"missing {sums_path}")
    entries: dict[str, str] = {}
    for line in sums_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        parts = line.split(maxsplit=1)
        if len(parts) != 2:
            errors.append(f"malformed SHA256SUMS line: {line}")
            continue
        entries[parts[1].strip()] = parts[0].strip()
    archive_name = f"boreal-{version}-linux-x86_64.tar.gz"
    for required in (archive_name, "install.sh"):
        if required not in entries:
            errors.append(f"SHA256SUMS missing {required}")
    for name, expected in entries.items():
        path = dist / name
        if not path.is_file():
            errors.append(f"SHA256SUMS lists missing file {name}")
            continue
        actual = hashlib.sha256(path.read_bytes()).hexdigest()
        if actual != expected:
            errors.append(f"checksum mismatch for {name}")
    install = dist / "install.sh"
    if install.is_file() and f'DEFAULT_TAG="v{version}"' not in install.read_text(encoding="utf-8"):
        errors.append("install.sh DEFAULT_TAG does not match Cargo.toml version")
    archive = dist / archive_name
    if archive.is_file():
        try:
            with tarfile.open(archive, "r:gz") as tf:
                names = set(tf.getnames())
            prefix = f"boreal-{version}-linux-x86_64/"
            for required in (
                "LICENSE",
                "COPYRIGHT",
                "THIRD-PARTY-NOTICES.md",
                "PRIVACY.md",
                "TERMS.md",
                "DISCLAIMER.md",
                "TRADEMARK.md",
                "SECURITY.md",
            ):
                if prefix + required not in names:
                    errors.append(f"release bundle missing {required}")
            for required in ("bin/boreal", "bin/boreal-gui", "libexec/boreal/boreald", "libexec/boreal/boreal-sync"):
                if prefix + required not in names:
                    errors.append(f"release bundle missing {required}")
        except tarfile.TarError as err:
            errors.append(f"cannot read {archive_name}: {err}")
    rpm_dir = dist / f"rpms-{version}"
    if rpm_dir.is_dir():
        for rpm_file in sorted(rpm_dir.glob("*.rpm")):
            proc = run(["rpm", "-qp", "--qf", "%{VERSION}-%{RELEASE}", str(rpm_file)], check=False)
            if proc.returncode != 0:
                errors.append(f"cannot inspect {rpm_file.name}: {proc.stderr.strip()}")
            elif not proc.stdout.startswith(f"{version}-"):
                errors.append(f"{rpm_file.name} version/release {proc.stdout!r} does not match {version}")
    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        raise SystemExit(1)
    print(f"Release integrity verified for {version}: {len(entries)} checksummed asset(s)")


def main() -> int:
    if len(sys.argv) < 2:
        mode = "verify-metadata"
        rest: list[str] = []
    else:
        mode = sys.argv[1]
        rest = sys.argv[2:]
    if mode == "make-source":
        make_source(rest)
    elif mode == "verify-metadata":
        verify_metadata()
    elif mode == "verify-dist":
        verify_dist(rest)
    else:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
