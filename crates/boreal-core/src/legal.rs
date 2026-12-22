// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Bundled legal, privacy, copyright and trademark documents for the GUI legal
//! centre and the offline CLI (`boreal legal`, `boreal license`).

/// Version of the project-authored legal documents bundled with Boreal.
pub const LEGAL_DOCUMENT_VERSION: &str = "1.0";
/// Last-updated date for the project-authored legal documents.
pub const LEGAL_LAST_UPDATED: &str = "2026-12-23";
/// Short copyright notice for Jrixalo-owned material.
pub const COPYRIGHT_NOTICE: &str = "Copyright © 2026 Jrixalo";

const PRIVACY_BODY: &str = include_str!("../../../PRIVACY.md");
const TERMS_BODY: &str = include_str!("../../../TERMS.md");
const DISCLAIMER_BODY: &str = include_str!("../../../DISCLAIMER.md");
const LICENSE_BODY: &str = include_str!("../../../LICENSE");
const COPYRIGHT_BODY: &str = include_str!("../../../COPYRIGHT");
const TRADEMARK_BODY: &str = include_str!("../../../TRADEMARK.md");
const SECURITY_BODY: &str = include_str!("../../../SECURITY.md");

/// One bundled legal or policy document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegalDocument {
    pub id: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub version: &'static str,
    pub last_updated: &'static str,
    /// Repository path of the authoritative source document.
    pub source_path: &'static str,
    pub body: &'static str,
}

pub const DOC_PRIVACY: LegalDocument = LegalDocument {
    id: "privacy",
    title: "Privacy Policy",
    summary: "What Boreal processes locally, when it contacts external services, and how to control or delete local data.",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "PRIVACY.md",
    body: PRIVACY_BODY,
};

pub const DOC_TERMS: LegalDocument = LegalDocument {
    id: "terms",
    title: "Terms of Use",
    summary: "Informational notices about Boreal, GPL-3.0-or-later rights, third-party software and external services.",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "TERMS.md",
    body: TERMS_BODY,
};

pub const DOC_LICENSE: LegalDocument = LegalDocument {
    id: "license",
    title: "Software Licence",
    summary: "Boreal is free software under the GNU General Public License v3.0 or later (GPL-3.0-or-later).",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "LICENSE",
    body: LICENSE_BODY,
};

pub const DOC_DISCLAIMER: LegalDocument = LegalDocument {
    id: "disclaimer",
    title: "Warranty & Disclaimers",
    summary: "GPL warranty terms, installation/firmware/migration risks, and preserved statutory consumer rights.",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "DISCLAIMER.md",
    body: DISCLAIMER_BODY,
};

pub const DOC_TRADEMARKS: LegalDocument = LegalDocument {
    id: "trademarks",
    title: "Copyright & Trademarks",
    summary: "Jrixalo copyright notice and Boreal™ / Jrixalo™ brand, logo and unofficial-distribution policy.",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "TRADEMARK.md",
    body: TRADEMARK_BODY,
};

pub const DOC_SECURITY: LegalDocument = LegalDocument {
    id: "security",
    title: "Security & Reporting",
    summary: "How to report vulnerabilities privately and what to expect from Boreal's security process.",
    version: LEGAL_DOCUMENT_VERSION,
    last_updated: LEGAL_LAST_UPDATED,
    source_path: "SECURITY.md",
    body: SECURITY_BODY,
};

/// Documents shown in the Legal & Privacy centre (Overview is generated separately).
pub const LEGAL_DOCUMENTS: &[LegalDocument] = &[
    DOC_PRIVACY,
    DOC_TERMS,
    DOC_LICENSE,
    DOC_DISCLAIMER,
    DOC_TRADEMARKS,
    DOC_SECURITY,
];

/// Look up a bundled legal document by its stable identifier.
pub fn legal_document(id: &str) -> Option<&'static LegalDocument> {
    let key = id.trim().to_ascii_lowercase();
    let key = match key.as_str() {
        "privacy-policy" => "privacy",
        "terms-of-use" | "terms" => "terms",
        "software-licence" | "software-license" | "licence" | "license" => "license",
        "warranty" | "warranties" | "warranty-disclaimers" | "warranty-and-disclaimers" => {
            "disclaimer"
        }
        "trademark"
        | "trademarks"
        | "copyright"
        | "copyright-trademarks"
        | "copyright-and-trademarks" => "trademarks",
        "security" | "security-reporting" | "security-and-reporting" => "security",
        other => other,
    };
    LEGAL_DOCUMENTS.iter().find(|d| d.id == key)
}

/// Strip leading source-control metadata comments (SPDX headers) from a
/// Markdown document before presenting it to readers.
fn strip_leading_comments(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_start_matches(['\n', '\r']);
        if let Some(after_open) = trimmed.strip_prefix("<!--")
            && let Some(end) = after_open.find("-->")
        {
            text = &after_open[end + 3..];
            continue;
        }
        return trimmed;
    }
}

/// Full display text for a document, including the Jrixalo copyright notice
/// ahead of the trademark policy.
pub fn document_text(doc: &LegalDocument) -> String {
    if doc.id == "trademarks" {
        format!(
            "{}\n\n---\n\n{}",
            strip_leading_comments(COPYRIGHT_BODY),
            strip_leading_comments(doc.body)
        )
    } else {
        strip_leading_comments(doc.body).to_string()
    }
}

/// Plain-language overview shown at the top of the Legal & Privacy centre and by
/// `boreal legal` when no specific topic is requested.
pub fn overview_markdown() -> String {
    format!(
        "# Legal & Privacy\n\n\
**Document version:** {LEGAL_DOCUMENT_VERSION}  \n\
**Last updated:** {LEGAL_LAST_UPDATED}\n\n\
Boreal™ is an independent free and open-source software project developed by \
Jrixalo and contributors and licensed under GPL-3.0-or-later. It is not an \
official product of Fedora, Red Hat, GNOME, KDE, Flathub, or any other external \
provider. Third-party names, logos and trademarks belong to their respective \
owners; listing software does not imply endorsement.\n\n\
## Quick summary\n\n\
- Boreal does not include advertising, analytics, telemetry, tracking or \
crash-reporting components, and does not require an account or licence \
acceptance to run.\n\
- Catalogue data, preferences, transaction history, snapshots and caches are \
stored locally on your computer.\n\
- Boreal connects to repositories, media servers, vendor download servers and \
websites only for features that need them; those providers receive ordinary \
network request information such as your IP address and request metadata.\n\
- Installed software and external services have their own licences, terms and \
privacy policies.\n\
- Diagnostic reports are sanitised by default before you preview, copy or save \
them, and are never uploaded by Boreal.\n\
- Report security issues privately through GitHub Security Advisories (see \
Security & Reporting).\n\n\
## Documents\n\n\
- Privacy Policy (PRIVACY.md) — local processing, external connections, \
retention, data deletion and your choices.\n\
- Terms of Use (TERMS.md) — informational notice; does not replace or restrict \
GPL-3.0-or-later rights.\n\
- Software Licence (LICENSE) — GNU General Public License v3.0 or later.\n\
- Third-Party Licences — offline explorer generated from Cargo.lock and \
THIRD-PARTY-NOTICES.md.\n\
- Warranty & Disclaimers (DISCLAIMER.md) — GPL warranty terms, operation risks \
and preserved statutory rights.\n\
- Copyright & Trademarks (COPYRIGHT, TRADEMARK.md) — Jrixalo copyright and \
Boreal™/Jrixalo™ brand policy.\n\
- Security & Reporting (SECURITY.md) — responsible disclosure procedure.\n\n\
See `docs/DATA-FLOW-AUDIT.md` in the source repository for the source-level \
data-flow audit behind the Privacy Policy.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bundled_legal_documents_are_present_and_versioned() {
        assert_eq!(LEGAL_DOCUMENTS.len(), 6);
        for doc in LEGAL_DOCUMENTS {
            assert!(!doc.title.is_empty(), "{} title", doc.id);
            assert!(!doc.summary.is_empty(), "{} summary", doc.id);
            assert!(doc.body.trim().len() > 200, "{} body too short", doc.id);
            assert_eq!(doc.version, LEGAL_DOCUMENT_VERSION);
            assert_eq!(doc.last_updated, LEGAL_LAST_UPDATED);
            assert!(doc.source_path.ends_with(".md") || doc.source_path == "LICENSE");
        }
        assert!(legal_document("privacy").is_some());
        assert!(legal_document("privacy-policy").is_some());
        assert!(legal_document("terms").is_some());
        assert!(legal_document("license").is_some());
        assert!(legal_document("disclaimer").is_some());
        assert!(legal_document("trademarks").is_some());
        assert!(legal_document("security").is_some());
        assert!(legal_document("does-not-exist").is_none());
    }

    #[test]
    fn licence_document_preserves_official_gpl_text_and_overview_is_honest() {
        assert!(
            DOC_LICENSE
                .body
                .starts_with("                    GNU GENERAL PUBLIC LICENSE")
        );
        assert!(DOC_LICENSE.body.contains("Version 3, 29 June 2007"));
        assert_eq!(COPYRIGHT_NOTICE, "Copyright © 2026 Jrixalo");
        let overview = overview_markdown();
        assert!(overview.contains("Boreal™"));
        assert!(overview.contains("not an official product"));
        assert!(overview.contains("GPL-3.0-or-later"));
        assert!(overview.contains("does not include advertising, analytics, telemetry"));
    }
}
