<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Release Provenance and Integrity

Boreal releases are built from committed, tagged sources with locked
dependencies. The scripts below use only free, locally available tools (git,
bash, Python 3, GNU tar/gzip, sha256sum, RPM tools, and Cargo) and require no
paid services or external accounts.

## Source provenance

Create a deterministic source tarball from a commit or tag:

```console
./scripts/release-provenance.py make-source v0.3.7 /tmp/boreal-source
```

The script uses `git archive` and `gzip -n`, writes
`boreal-<version>.tar.gz`, and writes a reproducible
`boreal-<version>.provenance.json` recording the version, git commit, tree,
source date epoch, and archive SHA-256. The same commit produces the same
archive bytes; `git archive` contains only tracked files from that commit.

## Release bundle and checksums

Build release assets from a clean checkout of the release commit:

```console
make -f packaging/Makefile release
SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)" ./scripts/build-release-assets.sh
```

`build-release-assets.sh` writes `dist/boreal-<version>-linux-<arch>.tar.gz`
with normalized archive order/ownership/timestamps and `gzip -n`, copies
`install.sh`, includes `LICENSE`, `COPYRIGHT`, `THIRD-PARTY-NOTICES.md`,
`PRIVACY.md`, `TERMS.md`, `DISCLAIMER.md`, `TRADEMARK.md` and `SECURITY.md` in
the bundle, and writes `dist/SHA256SUMS`. Binary reproducibility also depends on
the toolchain and system libraries, so use the same Fedora build environment
and `Cargo.lock` for reproducible binary builds.

RPMs are built from the tagged source tarball in a clean Fedora container; the
spec pins `Cargo.lock` and the release version.

## Verification

Run the repository-wide verification suite, which includes license/SPDX
compliance and release metadata consistency:

```console
./scripts/verify-all.sh
```

Verify a prepared release directory:

```console
./scripts/release-provenance.py verify-dist dist
```

This checks `SHA256SUMS` against the files on disk, the bundle contents
(`LICENSE`, `COPYRIGHT`, `THIRD-PARTY-NOTICES.md`, `PRIVACY.md`, `TERMS.md`,
`DISCLAIMER.md`, `TRADEMARK.md`, `SECURITY.md`, binaries), the version in
`install.sh`, and the version/release of any RPMs present in
`dist/rpms-<version>/`. For a published tag, also verify the tag points to the
expected commit (`git verify-tag vX.Y.Z` if the tag is signed) and compare the
published SHA-256 values with the local `dist/` output.

## Project version consistency

`scripts/release-provenance.py verify-metadata` checks that `Cargo.toml`,
`Cargo.lock`, `packaging/boreal.spec`, `install.sh`, the Qt CMake version, and
the latest AppStream release all agree on the workspace version. It also checks
that a deterministic `git archive` of HEAD is stable when produced twice (when
a Git checkout is available).

## Distribution eligibility

Boreal remains GPL-3.0-or-later so source and binary releases are eligible for
Fedora, COPR, and other free-software distribution channels subject to each
channel's packaging and trademark rules. Keep license, copyright, and
third-party notices intact in distributed artifacts.
