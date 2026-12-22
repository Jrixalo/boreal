<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Contributing to Boreal

Boreal is free software licensed under **GPL-3.0-or-later** (see
[LICENSE](LICENSE) and [COPYRIGHT](COPYRIGHT)). Contributions are welcome on
these terms.

## Developer Certificate of Origin (DCO 1.1)

All contributions must be signed off under the Developer Certificate of Origin
version 1.1 (<https://developercertificate.org/>). Add a sign-off trailer to
every commit:

```console
git commit -s -m "Your message"
```

This adds:

```text
Signed-off-by: Your Name <your-email@example.com>
```

By adding the sign-off you certify that:

- you have the right to submit the contribution under GPL-3.0-or-later;
- the contribution is your original work or is based on work whose license
  allows submission under GPL-3.0-or-later and whose notices are preserved;
- you understand that the contribution and its commits are public and may be
  redistributed under GPL-3.0-or-later; and
- you are not knowingly submitting code you are not entitled to license under
  these terms.

Use your real name and a working email address in the sign-off. If you are
contributing on behalf of an organization, ensure you are authorized to do so.

## Contribution license and copyright

Contributions are accepted under **GPL-3.0-or-later**. You retain copyright in
your contribution, and the project keeps your copyright and attribution
notices. No separate contributor license agreement is currently required, but
maintainers may ask for written clarification of rights when a contribution
has unclear provenance, is substantial, or mixes multiple licenses.

Do not add terms, restrictions, or proprietary notices that conflict with
GPL-3.0-or-later. Do not copy code, assets, or documentation from another
project unless its license is compatible with GPL-3.0-or-later and all
required attribution/notices are added to the repository and reflected in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## SPDX headers and licensing hygiene

Every first-party source, packaging, script, documentation, and data file must
carry consistent SPDX tags where its format permits comments, or a `.license`
sidecar for formats such as JSON and PNG:

```text
SPDX-FileCopyrightText: 2026 Jrixalo
SPDX-License-Identifier: GPL-3.0-or-later
```

The AppStream metadata file uses `CC0-1.0` as declared in the file. Run the
automated checks before submitting:

```console
./scripts/check-license-compliance.py --check
./scripts/verify-all.sh
```

If you add or update a dependency, regenerate [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)
and the embedded licence dataset `data/third-party-licenses.json` with
`./scripts/check-license-compliance.py --write`, and ensure the license is
compatible with GPL-3.0-or-later and permitted by the compliance script.

When you change network flows, local storage, diagnostics or user-facing legal
content, update [PRIVACY.md](PRIVACY.md), [docs/DATA-FLOW-AUDIT.md](docs/DATA-FLOW-AUDIT.md)
and the bundled legal documents (`crates/boreal-core/src/legal.rs`) together,
so the GUI Legal & Privacy centre and `boreal legal` stay consistent. Do not
translate or alter the authoritative GPL licence text; keep third-party
copyright/licence notices intact and run `./scripts/verify-all.sh`.

## Security reports and confidential material

Report security vulnerabilities privately as described in
[SECURITY.md](SECURITY.md), not in public issues. Keep confidential IP reviews,
patent-sensitivity research, proprietary architectural details, and
unpublished security details outside this public repository and public issue
tracker.

## Brand and runtime boundaries

- Brand and logo usage is covered by [TRADEMARK.md](TRADEMARK.md).
- Future independent proprietary runtimes must follow the boundary in
  [docs/RUNTIME-BOUNDARY.md](docs/RUNTIME-BOUNDARY.md): independent repository
  and build system, independent executable and versioning, documented
  general-purpose IPC only where appropriate, no proprietary source in Boreal,
  and no GPL code copied into proprietary components.

## Verification

Before opening a change, run the full local verification suite (formatting,
Clippy, workspace tests, zero-GTK check, packaging validation, license
compliance, and provenance metadata checks):

```console
./scripts/verify-all.sh
```

No functionality, UI, or architecture change should be bundled with purely
licensing, documentation, or compliance changes.
