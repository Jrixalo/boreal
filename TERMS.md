<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Boreal Terms of Use

**Document version:** 1.0
**Last updated:** 2026-12-23
**Applies to:** Boreal 0.3.6 and later documentation revisions

## Summary

This document is an **informational notice** about using Boreal. It is not a
proprietary end-user licence agreement and does not replace, restrict or modify
the **GNU General Public License v3.0 or later (GPL-3.0-or-later)** under which
Boreal is distributed. You do not need to accept this notice or any licence
click-through to run, study, modify, redistribute or fork Boreal; those rights
come from GPL-3.0-or-later and applicable law.

Boreal is an independent project, not an official Fedora, Red Hat, GNOME, KDE,
Flathub or vendor store. It helps you discover and manage software from
repositories and external providers you choose to use. Installed applications
and external services have their own licences, terms and privacy policies.

## 1. Description and purpose of Boreal

Boreal is a local software manager, catalogue search tool and workstation
utility for Linux desktop systems. It provides a GTK4/Libadwaita GUI, a
zero-GTK CLI and TUI, on-demand session daemon (`boreald`), synchronisation
worker (`boreal-sync`) and a privileged Polkit-gated helper (`boreal-helper`).
It supports Flatpak, DNF5/RPM, Homebrew/mise tools, AppImages, firmware updates
through fwupd, catalog metadata and workstation blueprints.

## 2. Independent project status

Boreal is developed independently by Jrixalo and contributors. It is not an
official distribution store, package manager or support channel of Fedora, Red
Hat, GNOME, KDE, Flathub, COSMIC, any Linux distribution or any third-party
application publisher. Third-party names, logos and trademarks remain the
property of their owners; listing software or displaying an icon does not imply
endorsement or partnership.

## 3. Relationship with third-party publishers

Applications and packages managed through Boreal are provided by third-party
publishers, distribution repositories and package maintainers. Boreal's
catalogue displays metadata and provenance information to help you make an
informed choice, but Boreal does not author, audit or warrant third-party
software. A verified badge or provenance tier reflects the evidence available
to Boreal at the time and never guarantees that an application is safe, free
from vulnerabilities, lawful in your jurisdiction or endorsed by Jrixalo.

## 4. External software and services

Boreal can contact external repositories, Flatpak remotes, media servers,
firmware services, vendor download servers and websites when you use features
that access them. Those services are governed by their own terms, availability
and privacy policies. You are responsible for complying with the terms that
apply to repositories, packages and websites you choose to use. Boreal does not
sell, resell or act as an agent for third-party software or services.

## 5. Software installation and removal

Installing, updating or removing software changes your system. You should
review transaction previews, source selections and permissions before
confirming an operation, and keep backups of important data. Boreal provides
snapshots, migration backups and rollback features as convenience tools with
limitations; they are not a substitute for independent backups. Removing an
application may differ from deleting its personal data, settings, cache or
snapshots; Boreal's dialogs distinguish these choices and you remain
responsible for deciding what to delete.

## 6. System modifications

Boreal can install packages, edit Flatpak permission overrides, add or modify
repositories, stage local packages, trigger migrations, update firmware and
apply blueprint changes. Some actions require administrator authorisation and
may affect system stability or other software. You should understand the
effect of a change before approving it. Boreal does not promise that changes
can always be reversed or that a system will remain compatible with future
updates.

## 7. Elevated privileges

Privileged operations use the system's established mechanisms — Polkit through
`boreal-helper`, or `sudo` for operations that require a password — and are
limited to the specific operation requested. Boreal does not run a permanent
root daemon. Administrators remain responsible for authorisation policy and for
understanding what an elevated action will change. Password prompts and
elevation reasons are shown before authentication where applicable.

## 8. Repository management

Boreal can display, enable or disable configured repositories/Flatpak remotes
and can add sources through supported workflows. Adding a third-party source
changes the trust relationship and the servers that future metadata and update
requests contact. You are responsible for reviewing source URLs, signing keys
and repository terms before adding or enabling them. Boreal may validate URLs
and signatures but cannot guarantee the trustworthiness of a repository.

## 9. Application compatibility

Boreal presents compatibility, sandbox and Wayland/display information based
on available metadata and local probes. Compatibility assessments are
informational and may be incomplete or change when applications, runtimes,
desktop environments or system libraries change. Boreal does not guarantee
that an application will run correctly on your hardware or desktop.

## 10. Availability and service interruptions

Boreal is local software and does not depend on a Jrixalo-operated account or
paid service. Features that rely on external repositories, vendor servers,
GitHub, network connectivity, system daemons or firmware services may be
unavailable, slow or change without notice. Boreal's optional background sync
and update features are under your control and may be affected by metered or
power-saving policies.

## 11. Intellectual property

Boreal's source code is licensed under GPL-3.0-or-later (see [LICENSE](LICENSE)
and [COPYRIGHT](COPYRIGHT)). Copyright and licence notices for third-party
components are recorded in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) and
in the corresponding components' own files. Third-party applications,
packages, icons, names and descriptions displayed in the catalogue remain the
property of their respective owners and are not claimed by Jrixalo.

Nothing in this notice restricts the rights granted to you by GPL-3.0-or-later,
including the rights to run, copy, modify, merge, publish, distribute,
sublicense or sell copies of GPL-covered parts in accordance with that licence.
This notice is not a proprietary EULA and imposes no additional licence
conditions on GPL-covered code.

## 12. Trademarks and branding

Boreal™ and Jrixalo™ names, logos and branding are addressed separately in
[TRADEMARK.md](TRADEMARK.md). Third-party names, logos and trademarks belong to
their owners. You may make accurate, nominative references to Boreal and
Jrixalo; modified or unofficial distributions must not misrepresent their
origin or endorsement. No registered trademark, registered company or registered
brand is claimed by this document.

## 13. External accounts

Boreal does not require an account to install, run or use its features. If you
use GitHub, a third-party repository, a vendor website or another external
service, your relationship with that service is governed by its own account
terms. Boreal does not create accounts, store your third-party service
credentials, or operate a user-account system.

## 14. Security and vulnerability reporting

Please report suspected security vulnerabilities privately as described in
[SECURITY.md](SECURITY.md). Do not exploit vulnerabilities against systems or
data you do not own or are not authorised to test. Boreal is provided with a
best-effort community security process and does not guarantee a response time,
bounty or compensation.

## 15. Applicable consumer rights

Nothing in the documentation for Boreal excludes or limits any statutory rights
you may have that cannot lawfully be excluded, including rights under the
Australian Consumer Law where it applies. Boreal is provided by an independent
project rather than a retail seller; nothing in this notice suggests a
commercial guarantee, service-level commitment or substitute for statutory
rights. If a mandatory law gives you rights that conflict with a statement in
this notice, those rights prevail to the extent required by law.

## 16. Changes to these terms

This informational notice may be updated as Boreal's documentation evolves.
The document version and last-updated date above identify the current revision,
and material changes are noted in [CHANGELOG.md](CHANGELOG.md). Earlier
releases retain their historical documentation and licences.

## 17. Contact information

Questions about Boreal's documentation or these notices can be raised through
the public repository at <https://github.com/Jrixalo/boreal/issues>. Security
reports should use the private process in [SECURITY.md](SECURITY.md). No
registered company, ABN, physical address, legal department or dedicated
support email is asserted by the project.

## Informational notices versus service-specific terms

Boreal's software is licensed under GPL-3.0-or-later. This Terms document is an
informational notice about the project and your use of the local application;
it is not a separate contractual licence and does not require acceptance
before running the software. Services operated by third parties (for example
GitHub, repository hosts, vendor download servers or firmware services) are
governed by their own terms. Any future optional service-specific terms would
need to be clearly separated from Boreal's GPL-covered software and would not
replace or restrict GPL rights; this document does not introduce terms for
speculative future products or services.
