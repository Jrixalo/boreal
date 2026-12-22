# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
# Boreal — English (United States) Fluent Translation Bundle (en-US)

app-title = Boreal Software Center
app-tagline = Fast, trustworthy Fedora software management

# Counts & Plurals
apps-count = { $count ->
    [zero] No applications
    [one] { $count } application
   *[other] { $count } applications
}

installed-apps-count = { $count ->
    [zero] No installed applications
    [one] { $count } installed application
   *[other] { $count } installed applications
}

packages-count = { $count ->
    [zero] No packages
    [one] { $count } package
   *[other] { $count } packages
}

search-results-count = { $count ->
    [zero] No matching applications found
    [one] { $count } matching application
   *[other] { $count } matching applications
}

updates-available = { $count ->
    [zero] System is up to date
    [one] { $count } update available
   *[other] { $count } updates available
}

security-updates-available = { $count ->
    [zero] No security updates pending
    [one] { $count } security update available
   *[other] { $count } security updates available
}

# Two-Lane Updates
lane1-title = Instant Updates (No Reboot)
lane1-subtitle = Flatpaks, CLI tools, and live applications that update immediately
lane2-title = System Updates (Requires Reboot)
lane2-subtitle = Kernel, drivers, core system libraries, and UEFI firmware staged safely offline
reboot-required-banner = A system restart is required to activate staged updates

# 4-Pillar Trust Tiers
trust-tier-1 = Tier 1 · Official / Verified FOSS
trust-tier-2 = Tier 2 · Verified Upstream Binary
trust-tier-3 = Tier 3 · Community Packaged
trust-tier-4 = Tier 4 · Unreviewed Third-Party
trust-tier-5 = Tier 5 · Unverified Local File

# Confinement Tiers (Anti-Paradox Law)
confinement-strict = Strict Sandbox (Portals Only)
confinement-tight = Scoped Sandbox
confinement-broad = Scoped Sandbox (Broad Access)
confinement-escape = Broad Host Access (Sandbox Escape)
confinement-host = Unsandboxed Host Package
confinement-unknown = Unknown Confinement (No Metadata)

# Workstation Blueprints
blueprint-drift-count = { $count ->
    [zero] Workstation matches blueprint
    [one] { $count } drift item detected
   *[other] { $count } drift items detected
}
blueprint-converged = Workstation is converged with blueprint { $name }
blueprint-blocked-remote = Remote blueprint blocked by security policy: { $reason }
blueprint-apply-plan = Convergence plan for blueprint { $name }
blueprint-repo-confirm = Repository toggle for { $repo } requires explicit administrator confirmation

# Search, Storage & CLI Hints
search-placeholder = Search apps, CLI tools, binaries (rg, fd), or operators (bin:, verified:)
storage-reclaimable = { $size } reclaimable across unused runtimes, orphans, and caches
cli-command-hint = Run { $cmd } in your terminal
dry-run-banner = Dry-run preview — no system changes will be made
