<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Boreal Privacy Policy

**Document version:** 1.0
**Last updated:** 2026-12-23
**Applies to:** Boreal 0.3.7 and later documentation revisions

## Summary

Boreal is a local desktop and command-line software manager developed by
Jrixalo and contributors. Boreal does not include advertising, analytics,
telemetry, crash-reporting or user-tracking components, does not sell personal
information, and does not require an account or licence acceptance to run.
Most processing happens on your computer: the software catalogue, search
queries, installed-software inventory, transaction history, snapshots and
preferences are stored locally.

Boreal does connect to software repositories, media servers and external
websites when you use features that need them (for example syncing the
catalogue, downloading icons or screenshots, installing or updating software,
or downloading an official vendor package). Those connections send ordinary
network request information to the receiving provider, including your IP
address and request metadata. When Boreal invokes system tools such as Flatpak,
DNF5/dnf5daemon, rpm or fwupd, those tools and the repositories or services they
are configured to use may make their own network requests under their own terms
and privacy policies.

This policy describes the current implementation. It is a project-authored
notice, not legal advice, and it is not a claim of compliance with any
particular privacy-law regime. See [docs/DATA-FLOW-AUDIT.md](docs/DATA-FLOW-AUDIT.md)
for the source-level audit behind this document.

## 1. Who develops Boreal

Boreal is an independent free and open-source project developed by **Jrixalo
and contributors** and licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)
and [COPYRIGHT](COPYRIGHT)). Boreal is not affiliated with, endorsed by, or an
official product of Fedora, Red Hat, GNOME, KDE, Flathub, or any other external
provider. The project is maintained through the public repository at
<https://github.com/Jrixalo/boreal>. No company registration, ABN, physical
office, support team or separate privacy email address is asserted by this
document; contact is handled through the project's GitHub repository
(see [Contact and privacy enquiries](#contact-and-privacy-enquiries)).

## 2. Scope of this policy

This policy covers the Boreal application and components distributed in this
repository: `boreal` (CLI/TUI), `boreal-gui`, `boreald`, `boreal-sync`,
`boreal-helper`, the packaged desktop/search-provider integrations, and the
installation and release scripts.

It does **not** cover:

- third-party software you install or manage through Boreal;
- third-party repositories, Flatpak remotes, Fedora repositories or vendor
  servers Boreal connects to;
- Flatpak, DNF5/dnf5daemon, rpm, fwupd, NetworkManager, UPower and other system
  services or command-line tools;
- external websites opened in your browser; or
- GitHub or other services used to host source code, releases or issue
  tracking.

Those services and programs have their own terms and privacy policies. See
[Third-party service providers](#third-party-service-providers).

## 3. Information processed locally

Boreal reads the following information locally to provide its features:

- **Software catalogue and metadata:** AppStream metadata from system cache
  directories, installed Flatpak metadata and summaries, local rpmdb/DNF5
  metadata, and curated CLI/tool descriptions bundled with Boreal. The merged
  catalogue is stored in `~/.cache/boreal/catalog.*.db` (or the XDG cache
  directory) and a symlink `catalog.current`.
- **Installed-software information:** installed Flatpak refs and permissions
  read from `/var/lib/flatpak` and `~/.local/share/flatpak`; installed DNF5/RPM
  packages and repository metadata from local dnf5daemon/rpmdb and
  `/var/cache/libdnf5`; binaries found in `/usr/bin` and configured paths;
  optional Homebrew, Distrobox, Toolbox and mise installation state when
  available. This information is used for search, trust assessment, updates,
  removal, storage accounting and blueprints.
- **Hardware and operating-system detection:** `/etc/os-release`,
  `/etc/fedora-release`, `/proc/self/mountinfo`, checks for local binaries and
  D-Bus services (dnf5daemon, rpm-ostree, fwupd), desktop/session environment
  variables (`XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`) and
  local battery/TPM2/LUKS checks for firmware pre-flight warnings. These values
  are shown in Boreal and may appear in a diagnostic report only in sanitised
  form.
- **Search and browsing:** queries are processed against the local SQLite
  full-text catalogue. Boreal does not store a persistent search history.
- **Transaction history and audit state:** `~/.local/state/boreal/state.db`
  stores Boreal-initiated transaction journal entries (`tx_journal`, with
  targets, timestamps, status and error details), pins/skip/soak rules,
  auto-masks, boot-recovery coordination, coexistence backups and media-cache
  index entries.
- **Snapshots and backups:** Flatpak application-data snapshots, migration
  snapshots and AppImage integration data are stored under
  `~/.local/share/boreal/` (snapshots, migrations, appimages).
- **Downloads:** local installers downloaded from official vendor pages are
  cached under `~/.cache/boreal/downloads/` until you remove them or use the
  data-management controls.
- **Preferences:** `~/.config/boreal/ui-settings.json` stores interface
  preferences (colour scheme, default mode, status-bar visibility, default
  Explore tab, automatic-sync preference, library-search preference and
  first-launch acknowledgement). Boreal does not store passwords or account
  credentials in this file.
- **Diagnostic information:** version numbers, GTK/Libadwaita versions, GPU
  policy decision, view mode, colour scheme, daemon status, directory paths and
  catalogue counts may be included in a diagnostic report you explicitly
  preview, copy or save. Reports are sanitised by default; see
  [Diagnostic exports](#diagnostic-exports).

## 4. Information transmitted externally

Boreal itself sends information over the network only for features that
require it, and does not include telemetry or analytics requests. Depending on
your actions and system configuration, the following external transmissions
can occur:

- **Media downloads:** application icons and screenshots referenced by the
  catalogue are fetched over HTTPS using the `reqwest` HTTP/2 client when
  online and not metered. The request includes the URL, HTTP headers (including
  a Boreal user agent), and your IP address. Responses are cached locally.
- **Catalogue synchronisation:** `boreal sync` (or the `boreal-sync` timer, if
  you enable it) reads local AppStream/Flatpak/rpm metadata and queries local
  dnf5daemon/Flatpak state. It does not contain its own telemetry. During
  sync, dnf5daemon or Flatpak may refresh metadata from the repositories they
  are configured to use; those refresh operations are performed by the system
  package managers and are subject to their configuration. If online and not
  metered, sync may also prefetch remote icons through the media pipeline.
  `--local-only` and `--skip-rpm` limit sync work.
- **Package installation, updates and removal:** Boreal invokes system tools
  such as `flatpak`, `dnf5`/dnf5daemon, `rpm`, `bootc`/rpm-ostree and
  `fwupd` (through D-Bus or the privileged helper). Those tools contact their
  configured repositories or firmware services to download metadata and
  packages, verify signatures and apply changes. Boreal itself does not
  proxy or log those transfers; the system tools and repositories receive the
  request metadata directly.
- **Official vendor downloads:** for vendor applications listed in
  `data/vendor-apps.json`, pressing the download action makes an HTTPS request
  to the vendor's configured URL (for example an official RPM download page or
  server), using a Boreal user agent and storing the completed file in the
  local download cache. Boreal does not upload your files to the vendor.
- **Remote blueprints:** `boreal blueprint apply` and `boreal blueprint diff`
  can fetch a remote HTTPS blueprint URI that you explicitly supply (using
  `curl`); local blueprint files remain local.
- **External websites:** links to homepages, vendor pages, issue trackers and
  documentation open in your default browser. The destination site receives
  the request according to its own policy.
- **GitHub:** the optional `install.sh` installer downloads release assets and
  `SHA256SUMS` from GitHub Releases and may query the GitHub Releases API to
  resolve the latest release tag. The project's issue tracker and source
  repository are hosted on GitHub.

Network connections necessarily reveal network-level information to the
destination, including your IP address, requested URLs, HTTP headers and
timing. Boreal does not operate a proxy or anonymisation service for these
connections.

## 5. Software source and repository connections

Boreal uses the repositories, Flatpak remotes, DNF5 repositories and remote
URLs configured on your system. Adding or enabling a source changes which
servers receive future metadata and package requests from Flatpak or DNF5.
Boreal displays configured sources in Software Sources and provides contextual
notices when you add third-party sources. Boreal does not claim that a
repository or application is safe merely because it is listed or marked as
verified; see [DISCLAIMER.md](DISCLAIMER.md).

## 6. Third-party service providers

Boreal does not use advertising networks, analytics providers, telemetry
collectors, crash-reporting services or data brokers. No such integration is
present in the source tree at this version. If you configure third-party
repositories or Flatpak remotes, or use Boreal's links to external sites, the
operators of those services provide their own services to you under their own
terms and privacy policies. Common examples include Flathub, Fedora
repositories/registry, LVFS (through fwupd), GitHub, and software vendors whose
official packages you choose to download.

## 7. Application catalogue refreshes

Catalogue refreshes are initiated manually by `boreal sync`, the GUI Sync
action, or an enabled `boreal-sync.timer`. They read local AppStream catalogues
and local package-manager state, and may query local dnf5daemon/Flatpak state.
A refresh does not require an account. The result is written to the local
catalogue database with generation swapping and old-generation cleanup. You
can control automatic refresh by not enabling the timer; the GUI's "Sync
Catalog on Start" preference is off by default.

## 8. Remote media downloads

Remote icons and screenshots are fetched on demand or during online sync when
the catalogue provides a remote URL. The media pipeline uses bounded
concurrency, a 4 MiB size limit, timeouts and a metered-network gate that skips
uncached screenshots when NetworkManager reports a metered connection. Cached
files are stored in `~/.cache/boreal/media/` and indexed in `state.db`; you can
clear this cache from Legal & Privacy → Data Management or `boreal clean
--cache`.

## 9. Installed software information

Boreal reads installed package and application inventories to show what is
installed, compute update plans and assess trust/permissions. This inventory
is processed locally and is not uploaded by Boreal. Installed refs may include
application IDs, versions, origins, sizes, permissions, and package names.

## 10. Search and browsing behaviour

Search queries and filter selections are evaluated locally against the SQLite
catalogue. Boreal does not send search queries to a remote search service and
does not maintain a durable search history. The optional desktop search
providers (KRunner, GNOME Shell search provider, pop-launcher) run locally and
call the local `boreal search --json` command or session D-Bus service.

## 11. Local configuration

Interface preferences are stored in `~/.config/boreal/ui-settings.json` (or
the platform XDG configuration path). GitHub repository sources are stored in
`~/.config/boreal/github-repos.json`: fresh profiles start from a bundled
curated list (embedded in the application from `data/github-sources.json`) and
the list is written to the config file once you add, remove or toggle a
source (including `boreal github add`). Listing, adding, enabling, disabling
or removing sources is local and makes no network request. Boreal also reads system
configuration for Flatpak remotes, DNF5 repositories and PKI/GPG keyrings.
Configuration is local; no configuration is uploaded by Boreal.

## 12. Diagnostic exports

The GUI can build a diagnostic report containing Boreal/GTK/Libadwaita
versions, host mode and backend availability, catalogue counts, view/theme
state and directory locations. Diagnostic reports are **sanitised by default**
before preview, copy or save: home-directory usernames are replaced, hostnames,
IP and MAC addresses, hardware/device identifiers, authentication tokens, API
keys, cookies, credentials, sensitive environment values, private repository
credentials and sensitive URL query parameters are redacted. You can preview
the exact text before copying or saving it, and Boreal does not upload it
anywhere. `boreal doctor` prints host and catalogue diagnostics to your
terminal; it does not upload them.

## 13. Transaction history

Boreal records transactions it initiates (for example `gui-*` journal entries)
in `~/.local/state/boreal/state.db` so that history and undo guidance can be
shown and interrupted operations can be recovered. Entries include a
transaction ID, timestamps, backend, operation, scope, target names/paths,
status and error details. History is local and can be cleared for terminal
(committed/cancelled/failed) transactions from Legal & Privacy → Data
Management; active/recovery journal entries are preserved.

## 14. Data retention

Local data remains on your system until you remove it, clear it through
Boreal's data-management controls, or your system's normal cleanup removes it.
Boreal does not run a remote retention process because it does not operate a
server for your data. Snapshots, migration backups, downloads and caches are
kept until removed; see [Cache management](#15-cache-management) and
[Data deletion](#16-data-deletion). The media cache enforces its configured
disk budget and may evict least-recently-used entries.

## 15. Cache management

You can inspect local storage usage and clear eligible caches in Legal &
Privacy → Data Management in the GUI. Boreal reports catalogue database size,
media/icon/screenshot cache size, download cache size, transaction-history
state database size, snapshot storage and configuration/data/cache locations.
Clearing the media cache or download cache removes only those Boreal-managed
caches after confirmation; it does not uninstall applications or delete
personal application data, snapshots or recovery journals. The CLI also
provides `boreal storage` and `boreal clean` for cache/runtime/orphan cleanup.

## 16. Data deletion

To delete Boreal's local data:

- Use Legal & Privacy → Data Management to clear caches, terminal transaction
  history, reset interface preferences, or reopen the welcome experience.
- Remove specific files or directories you no longer want (for example
  `~/.cache/boreal`, `~/.local/state/boreal`, or snapshots under
  `~/.local/share/boreal/snapshots`). Removing the catalogue causes Boreal to
  rebuild it on the next sync.
- Uninstalling Boreal with `install.sh --uninstall` removes installed binaries,
  units and desktop files but preserves personal application data, snapshots
  and configuration by default; remove those directories manually if you want
  them deleted.

Deleting Boreal's local data does not delete data held by external repositories
or services; contact those providers for their records.

## 17. User-controlled permissions

Boreal displays and edits Flatpak user permission overrides through the
permissions UI/CLI (`boreal perms`). System-wide package and Flatpak changes
may require administrator authorisation through Polkit or `sudo`; passwords
entered in Boreal's sudo prompt are passed to the system `sudo` mechanism for
that operation and are not stored in Boreal's configuration or history.
Boreal respects the system's configured repositories and remotes unless you
explicitly add or change them.

## 18. Security practices

Boreal uses local files with user-only permissions for private caches where
applicable, validates local package paths and remote URLs, restricts remote
blueprints to HTTPS, verifies downloaded release assets with SHA-256, relies on
Flatpak/DNF5/RPM signature verification for package operations, and separates
privileged helper actions through Polkit and a confined system D-Bus service.
No system can be guaranteed completely secure; report vulnerabilities
privately as described in [SECURITY.md](SECURITY.md).

## 19. External links

Links to third-party websites open in your browser and are governed by the
destination site's terms and privacy policy. Boreal labels or explains external
destinations where appropriate and only opens verified `http(s)` URLs through
the browser for user-initiated actions.

## 20. International data processing

Boreal itself does not operate an international data-processing service.
External repositories, media servers, vendor download servers, firmware
services and websites you connect to may process network requests in
jurisdictions other than yours according to their own policies.

## 21. Applicable privacy rights

Depending on where you live, you may have rights under local privacy law
(such as access, correction, deletion, or objection rights). Because Boreal
does not operate an account system or a server holding your personal data,
most Boreal data is under your direct local control and can be inspected or
deleted as described above. For data held by third-party repositories or
services, contact that provider. This document does not claim universal
compliance with the GDPR, CCPA, the Australian Privacy Principles or any other
specific privacy framework; consult the applicable law and the relevant
provider's policy. For questions about Boreal itself, use the contact method
below.

## 22. Policy changes

This policy is versioned with Boreal's documentation. Material changes will
be recorded in [CHANGELOG.md](CHANGELOG.md) and reflected in the document
version and last-updated date above. Earlier releases retain their historical
documentation and licences.

## Contact and privacy enquiries

Privacy questions or concerns about Boreal can be raised through the public
issue tracker at <https://github.com/Jrixalo/boreal/issues> (mark the issue as
a privacy enquiry). Do not include passwords, tokens or other secrets in a
public issue; use GitHub's private vulnerability reporting described in
[SECURITY.md](SECURITY.md) for security-sensitive matters.
