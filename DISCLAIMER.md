<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Boreal Warranty and Liability Disclaimers

**Document version:** 1.0
**Last updated:** 2026-12-23
**Applies to:** Boreal 0.3.7 and later documentation revisions

## Summary

Boreal is free software provided under GPL-3.0-or-later, including the
warranty disclaimer and limitation of liability in that licence (see
[LICENSE](LICENSE)). Boreal is provided as-is without a guarantee that it is
suitable for your needs or error-free. Installing, removing, migrating or
updating software, changing repositories, and flashing firmware can cause data
loss, system instability or downtime; keep independent backups and review plans
before confirming changes. Nothing here excludes rights you have under
applicable law that cannot lawfully be excluded, including the Australian
Consumer Law where it applies.

## 1. Applicable GPL warranty provisions

Boreal is distributed under GPL-3.0-or-later. Section 15 of the licence
provides, in substance, that the program is provided without any warranty to
the extent permitted by applicable law, and that the copyright holders and
contributors are not liable for damages arising from use of the program except
as required by applicable law. Those licence terms form part of the terms
under which Boreal is provided. This document summarises them for practical
clarity; the licence text controls.

## 2. No guarantee of suitability

Boreal is not guaranteed to be fit for a particular purpose, compatible with a
specific desktop environment, distribution version, hardware configuration or
workflow, or free from defects. Catalogue information, trust tiers, compatibility
assessments and displayed metadata are informational only and may be incomplete
or out of date.

## 3. Installation and removal risks

Installing, upgrading, downgrading or removing software changes your system.
Operations can fail part-way, leave configuration behind, change default
applications, alter dependencies or require a reboot. Review previews and
confirmations before proceeding. Removing an application may not remove its
personal data, settings or caches unless you explicitly select the relevant
option; deleting that data may be irreversible.

## 4. Potential application incompatibility

Applications may be incompatible with your libraries, kernels, runtimes,
desktop environment, graphics hardware or other applications. Flatpak
permissions, sandbox settings, Wayland/X11 behaviour and dependencies can
change between versions. Boreal does not guarantee that any application or
runtime will work correctly after installation or an update.

## 5. Package conflicts and dependency issues

Package managers and repository changes can produce dependency conflicts,
replace or remove packages, or require restarts. Boreal attempts to display
solver problems and safe constraints, but does not guarantee that a proposed
transaction is complete or appropriate for your system. Third-party
repositories may introduce conflicting packages or signing-key requirements.

## 6. Data corruption and data loss

Software installation, removal, migration, rollback and snapshot/restore
operations can cause data loss or corruption if interrupted, misconfigured or
affected by unrelated system faults. Snapshots and migration backups are
best-effort conveniences and may not capture every file, permission or state
outside their documented scope. Keep independent backups of important data.
Do not rely on a single recovery mechanism.

## 7. Firmware update interruptions

Firmware updates performed through fwupd or vendor mechanisms carry risk of
interruption, power loss, hardware-specific failure, boot problems and
inaccessibility of encrypted volumes (for example TPM2 + LUKS recovery
passphrases). Boreal displays pre-flight power, battery and hardware
information where available, but cannot guarantee that a firmware update is
safe for your hardware. Follow the firmware vendor's instructions and ensure
a reliable power source and recovery plan.

## 8. Operating system upgrade risks

Atomic/bootc/rpm-ostree deployment changes, DNF5 system upgrades and offline
update staging can affect bootability, drivers, SELinux policy and application
compatibility. Boreal does not guarantee that an OS upgrade can be rolled back
or that rollback will preserve all data or configuration. Review update
classification and reboot requirements before applying changes.

## 9. Unofficial repositories and unverified applications

Repositories, Flatpak remotes and applications from third parties may be
unmaintained, malicious, incompatible or insecurely built. Boreal may display a
trust tier, warnings or provenance metadata, but listing or verifying metadata
does not guarantee safety, legality, quality or endorsement. You are
responsible for deciding whether to trust a source and for reviewing
third-party licences and privacy policies. A verified publisher badge does not
guarantee an application is free from vulnerabilities.

## 10. External download sources

Boreal may download official vendor packages or remote blueprints from external
URLs you select. Network transfers can fail, be redirected, be interrupted or
serve content that changes after the catalogue was built. Verify checksums,
signatures and source identity where available and review local packages in
Boreal's sideload inspector before installing.

## 11. Application migration

Source migrations (for example between Flatpak remotes) can encounter
incompatible application data, changed permissions, downgrade risks, unavailable
old versions, interrupted downloads or failed cleanup. Migration snapshots are
retained for a limited revert window and may not cover every external file.
Boreal provides recovery features on a best-effort basis and cannot guarantee a
loss-free migration.

## 12. Snapshot and rollback limitations

Application-data snapshots, migration backups and system rollback features may
not capture caches, external storage, open files, runtime state, hardware
firmware or data outside the targeted application. Restores can fail if disk
space is insufficient, files changed, or the application/OS version has moved
on. Snapshot retention, deduplication and reflink support depend on the
filesystem and available tools.

## 13. Experimental features

Features marked as preview, draft, optional or experimental may change,
be incomplete or be unsuitable for critical systems. Examples may include
optional Qt frontends, vendor download integrations, blueprint application
automation, policy/scan heuristics or non-default host integrations. Evaluate
them in a test environment before relying on them.

## 14. Statutory rights

Nothing in this document excludes, restricts or modifies any right or remedy
you have under applicable law that cannot lawfully be excluded or limited,
including non-excludable consumer guarantees under the Australian Consumer Law
where it applies. Where a mandatory statutory provision gives you rights that
conflict with a statement in this document, those rights apply to the extent
required by law. This document does not assert that Jrixalo has absolutely no
liability in all circumstances.

## 15. Independent project and third-party software

Boreal is an independent project. Third-party applications, packages,
repositories, hardware firmware and external services are provided by their
respective owners under their own licences, warranties and terms. Boreal does
not assume responsibility for third-party software or services. Questions about
this document can be raised at
<https://github.com/Jrixalo/boreal/issues>; security issues should follow
[SECURITY.md](SECURITY.md).
