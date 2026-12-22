// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Concise, contextual safety notices used by GUI operation dialogs and CLI
//! explanations. Notices are informational and never claim a verified
//! publisher guarantees that software is safe.

/// Contexts where a concise safety notice is appropriate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContextualNoticeKind {
    UnverifiedApplication,
    SideloadedPackage,
    ThirdPartyRepository,
    PrivilegedOperation,
    FirmwareUpdate,
    ApplicationMigration,
    DestructiveUninstallation,
    DiagnosticExport,
    ExternalWebsite,
}

/// Severity-appropriate notice content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextualNotice {
    pub kind: ContextualNoticeKind,
    /// `"info"`, `"warning"` or `"danger"` (matches `jx_alert` tone classes).
    pub severity: &'static str,
    pub icon: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
}

/// Return the concise notice for a contextual operation.
pub fn contextual_notice(kind: ContextualNoticeKind) -> ContextualNotice {
    match kind {
        ContextualNoticeKind::UnverifiedApplication => ContextualNotice {
            kind,
            severity: "warning",
            icon: "boreal-warning-symbolic",
            title: "Unverified publisher or provenance",
            detail: "Publisher identity or package provenance could not be verified from the available source metadata. Review the source, permissions and scripts before installing; a verified publisher never guarantees that an application is safe or free from vulnerabilities.",
        },
        ContextualNoticeKind::SideloadedPackage => ContextualNotice {
            kind,
            severity: "warning",
            icon: "boreal-warning-symbolic",
            title: "Local sideloaded package",
            detail: "Local RPM, Flatpak, Flatpakref and AppImage files may originate outside configured repositories and have not been verified by a repository. Inspect signatures, contents and scripts before installing.",
        },
        ContextualNoticeKind::ThirdPartyRepository => ContextualNotice {
            kind,
            severity: "info",
            icon: "boreal-repo-symbolic",
            title: "Adding a source changes trust relationships",
            detail: "Adding or enabling a third-party repository or Flatpak remote changes which servers your system trusts and contacts for future metadata, updates and packages. Review its URL, signing keys and terms before adding it.",
        },
        ContextualNoticeKind::PrivilegedOperation => ContextualNotice {
            kind,
            severity: "info",
            icon: "boreal-key-symbolic",
            title: "Why administrator privileges are required",
            detail: "Elevated privileges are requested only to change system-wide software, repositories or Flatpak installations that normal user permissions cannot modify. Review the command and affected packages before authenticating.",
        },
        ContextualNoticeKind::FirmwareUpdate => ContextualNotice {
            kind,
            severity: "warning",
            icon: "boreal-warning-symbolic",
            title: "Firmware update risks",
            detail: "Firmware updates can be interrupted by power loss or hardware failure and may affect boot or disk-encryption recovery. Connect reliable power, back up recovery keys/passphrases, and do not power off during flashing.",
        },
        ContextualNoticeKind::ApplicationMigration => ContextualNotice {
            kind,
            severity: "warning",
            icon: "boreal-warning-symbolic",
            title: "Application migration risks",
            detail: "Migrating a Flatpak source can encounter incompatible application data, changed permissions, downgrade risks, interrupted downloads or incomplete cleanup. A migration snapshot is kept for the limited revert window; keep backups of important data.",
        },
        ContextualNoticeKind::DestructiveUninstallation => ContextualNotice {
            kind,
            severity: "warning",
            icon: "boreal-trash-symbolic",
            title: "Removal is not data deletion by default",
            detail: "Uninstalling an application removes the package/binary. Personal settings and user data (such as ~/.var/app) are preserved unless you explicitly select deletion; deleting them is irreversible.",
        },
        ContextualNoticeKind::DiagnosticExport => ContextualNotice {
            kind,
            severity: "info",
            icon: "boreal-info-symbolic",
            title: "Diagnostic report is sanitised by default",
            detail: "Preview the report before copying or saving it. Usernames, home paths, hostnames, IP/MAC addresses, serials, tokens, cookies, credentials and sensitive query parameters are redacted. Boreal never uploads diagnostics.",
        },
        ContextualNoticeKind::ExternalWebsite => ContextualNotice {
            kind,
            severity: "info",
            icon: "boreal-globe-symbolic",
            title: "Opening an external website",
            detail: "This link opens an external destination in your default browser. The destination site receives request information such as your IP address under its own terms and privacy policy.",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_contextual_notices_are_concise_and_honest() {
        let kinds = [
            ContextualNoticeKind::UnverifiedApplication,
            ContextualNoticeKind::SideloadedPackage,
            ContextualNoticeKind::ThirdPartyRepository,
            ContextualNoticeKind::PrivilegedOperation,
            ContextualNoticeKind::FirmwareUpdate,
            ContextualNoticeKind::ApplicationMigration,
            ContextualNoticeKind::DestructiveUninstallation,
            ContextualNoticeKind::DiagnosticExport,
            ContextualNoticeKind::ExternalWebsite,
        ];
        for kind in kinds {
            let notice = contextual_notice(kind);
            assert_eq!(notice.kind, kind);
            assert!(matches!(notice.severity, "info" | "warning" | "danger"));
            assert!(!notice.title.is_empty());
            assert!(notice.detail.len() > 40 && notice.detail.len() < 420);
            assert!(!notice.detail.to_ascii_lowercase().contains("100% safe"));
            assert!(
                !notice
                    .detail
                    .to_ascii_lowercase()
                    .contains("guaranteed safe")
            );
        }
        let unverified = contextual_notice(ContextualNoticeKind::UnverifiedApplication);
        assert!(unverified.detail.contains("could not be verified"));
        assert!(unverified.detail.contains("never guarantees"));
        let removal = contextual_notice(ContextualNoticeKind::DestructiveUninstallation);
        assert!(removal.detail.contains("preserved unless"));
        let diag = contextual_notice(ContextualNoticeKind::DiagnosticExport);
        assert!(diag.detail.contains("never uploads"));
    }
}
