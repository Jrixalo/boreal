<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Runtime Boundary and Independent Components

Boreal is licensed under **GPL-3.0-or-later**. This document records the
architectural boundary expected between Boreal and any future independent
proprietary runtime or companion component. It is a project engineering and
compliance guideline, not legal advice.

## Separate repository and build system

- A future proprietary runtime must live in its own repository with its own
  build system, dependency declarations, license files, and release process.
- Do not add proprietary source files, build scripts, or license files to the
  Boreal repository, and do not make Boreal's build link or bundle proprietary
  code.
- Boreal releases must contain only GPL-3.0-or-later-compatible code and
  separately licensed third-party components recorded in
  [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

## Independent executable and versioning

- The independent runtime must ship as its own executable/package with its own
  name and versioning scheme, separate from `boreal`, `boreal-gui`, `boreald`,
  `boreal-sync`, and `boreal-helper`.
- Do not bundle a proprietary runtime inside Boreal's release bundle, RPM
  subpackages, AppImage, or Flatpak packages, and do not bundle Boreal inside a
  proprietary product unless the GPL obligations are independently satisfied.
- Do not use Boreal's package identifiers, D-Bus names, or version numbers to
  represent a different product.

## Documented general-purpose IPC interface

Where the systems need to cooperate, prefer a documented general-purpose
protocol at a stable boundary rather than shared source code:

- Boreal's Session D-Bus service is `dev.boreal.Store1` at object path
  `/dev/boreal/Store1` (and its documented search-provider/KRunner interfaces).
- Boreal's privileged helper is `dev.boreal.Helper1` at object path
  `/dev/boreal/Helper1`, restricted by the Polkit policy and SELinux policy in
  `packaging/`.
- Boreal's CLI supports machine-readable `--json` output for documented
  commands; parsers should rely only on documented public fields and version
  their expectations.

Interface descriptions and Boreal's own protocol implementations remain
GPL-3.0-or-later. An independent implementation may use the documented general
purpose protocol, but interface documentation must not be treated as a license
to copy Boreal source code, internal headers, or implementation details into a
proprietary component.

## No proprietary source code in Boreal; no GPL code in proprietary components

- Boreal's repository must not contain proprietary source code, confidential
  implementation details, or code that cannot be distributed under
  GPL-3.0-or-later.
- Proprietary components must not copy, link, or incorporate GPL-3.0-or-later
  code from Boreal unless a separate compatible license or legal analysis
  permits it. Do not copy internal headers, Rust modules, QML components, or
  scripts into a proprietary codebase.
- Keep separate copyright, license, and third-party notices on both sides.

## Privacy and legal materials

Boreal's bundled legal and privacy documents, the source-level data-flow audit
(`docs/DATA-FLOW-AUDIT.md`), the contextual safety notices and the generated
third-party licence dataset (`data/third-party-licenses.json`) are public
project materials under GPL-3.0-or-later (except third-party licence texts,
which retain their own licences and attribution). They contain no confidential
IP analysis, patent-sensitivity research or proprietary architectural details.
The Legal & Privacy centre, first-launch welcome screen and `boreal legal` /
`boreal license` / `boreal licenses` / `boreal privacy` commands work fully
offline.

---

## Process separation is not by itself a compliance argument

Running two programs in separate processes, communicating over D-Bus, IPC, or
sockets, does not by itself guarantee that the GPL-3.0-or-later does not apply
to the combined work or to a proprietary component. Whether code is a
derivative work, a combined work, or merely an independent program using a
general-purpose interface depends on how it is structured, distributed, and
used, and on applicable law.

Do not assume process separation alone guarantees compliance. Before shipping a
combined product, review license compatibility, code boundaries, shared
headers/schemas, distribution method, and GPL source-offer obligations with
qualified counsel, and document the analysis outside the public repository
where it is confidential.

## Public and confidential material

This public document describes only general architectural boundaries. Keep
confidential IP reviews, patent-sensitive research, proprietary architecture
details, and unpublished legal analysis outside the public Boreal repository.
