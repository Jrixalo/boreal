<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Security Policy

**Document version:** 1.0
**Last updated:** 2026-12-23

## Supported versions

Security fixes are provided for the latest released Boreal version (currently
the `0.3.x` series) on a best-effort basis. Older releases may not receive
fixes; if you are using an older tag, reproduce against the latest release and
report the affected version in your report.

## Responsible disclosure

Please do **not** open a public GitHub issue, discussion, or pull request for a
suspected vulnerability before a fix or coordinated disclosure is agreed.

Use GitHub's private vulnerability reporting on the repository:

1. Open <https://github.com/Jrixalo/boreal/security> and choose
   **Report a vulnerability** (GitHub Security Advisories), or use the
   repository's **Security** tab.
2. Include:
   - affected Boreal version/tag and install method (user bundle or RPM);
   - operating system, kernel, Flatpak/DNF5 versions, and host mode from
     `boreal doctor --json` where relevant;
   - exact reproduction steps and commands;
   - observed and expected behavior, impact, and any proof-of-concept code or
     logs; and
   - your preferred attribution name/handle for the advisory.

Keep secrets, personal data, and unrelated third-party system data out of the
report. If you need to exchange additional confidential details, use the
private advisory thread.

## What to expect

- Maintainers aim to acknowledge reports and assess severity within a few
  business days where possible; this is a best-effort community process with no
  guaranteed response time or compensation.
- We will coordinate a fix, regression test, and release where feasible.
- Please allow a reasonable period after a fix is released before public
  disclosure. We will credit reporters in the advisory unless you ask not to.
- This project does not operate a paid bug-bounty program and does not require
  any paid service, subscription, or external legal agreement to report an
  issue.

## Scope

In scope: Boreal CLI/TUI, `boreald`, `boreal-sync`, `boreal-helper`, GUI,
blueprints, catalog/sync parsing, permission/override handling, snapshots and
migration flows, packaging scripts, and release/provenance scripts in this
repository.

Out of scope: vulnerabilities in upstream Fedora/Flatpak/DNF5/GTK components or
third-party services; issues that require already-compromised root/local
credentials; social engineering; and denial-of-service against third-party
services. Report upstream issues to their respective projects.

## Good-faith research

We welcome good-faith security research that respects privacy, avoids
destroying data or disrupting services, and follows this disclosure process.
Access only systems and data you own or are authorized to test. Do not include
confidential IP reviews, patent-sensitivity research, or unpublished
proprietary architectural details in public issues or this repository.
