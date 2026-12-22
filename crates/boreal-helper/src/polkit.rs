// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-`zbus_polkit` native `zbus` client for `org.freedesktop.PolicyKit1.Authority`.
//!
//! Uses a direct `#[zbus::proxy]` binding to avoid `zbus_polkit` crate version clashes
//! while keeping strict fail-closed Polkit authorization checks on every privileged RPC.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;
use zbus::zvariant::{Type, Value};

/// Polkit `CheckAuthorizationFlags::AllowUserInteraction` (`0x1`).
pub const ALLOW_USER_INTERACTION: u32 = 1;

/// Canonical Polkit action identifiers for `dev.boreal.Helper1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HelperAction {
    DnfInspect,
    DnfHistoryUndo,
    DnfHistoryRollback,
    RepoManage,
    RepoCopr,
    DnfStageRpm,
    BootcInspect,
    BootcUpgrade,
    BootcSwitch,
    BootcRollback,
    SysextManage,
}

impl HelperAction {
    /// Exact Polkit action ID matching `dev.boreal.helper.policy`.
    pub const fn action_id(self) -> &'static str {
        match self {
            Self::DnfInspect => "dev.boreal.helper.dnf.inspect",
            Self::DnfHistoryUndo => "dev.boreal.helper.dnf.history-undo",
            Self::DnfHistoryRollback => "dev.boreal.helper.dnf.history-rollback",
            Self::RepoManage => "dev.boreal.helper.repo.manage",
            Self::RepoCopr => "dev.boreal.helper.repo.copr",
            Self::DnfStageRpm => "dev.boreal.helper.dnf.stage-rpm",
            Self::BootcInspect => "dev.boreal.helper.bootc.inspect",
            Self::BootcUpgrade => "dev.boreal.helper.bootc.upgrade",
            Self::BootcSwitch => "dev.boreal.helper.bootc.switch",
            Self::BootcRollback => "dev.boreal.helper.bootc.rollback",
            Self::SysextManage => "dev.boreal.helper.sysext.manage",
        }
    }
}

/// D-Bus `(sa{sv})` subject identifying a caller on the system bus.
#[derive(Debug, Serialize, Type)]
pub struct PolkitSubject<'a> {
    pub subject_kind: &'a str,
    pub subject_details: HashMap<&'a str, Value<'a>>,
}

impl<'a> PolkitSubject<'a> {
    /// Build a `system-bus-name` Polkit subject for the given unique bus sender name.
    pub fn system_bus_name(sender: &'a str) -> Self {
        let mut details = HashMap::with_capacity(1);
        details.insert("name", Value::from(sender));
        Self {
            subject_kind: "system-bus-name",
            subject_details: details,
        }
    }
}

/// D-Bus `(bba{ss})` response returned by `PolicyKit1.Authority.CheckAuthorization`.
#[derive(Debug, Clone, Deserialize, Type, PartialEq, Eq)]
pub struct AuthorizationResult {
    pub is_authorized: bool,
    pub is_challenge: bool,
    pub details: HashMap<String, String>,
}

/// Native `zbus` proxy for `org.freedesktop.PolicyKit1.Authority`.
#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
pub trait PolkitAuthority {
    #[zbus(name = "CheckAuthorization")]
    async fn check_authorization(
        &self,
        subject: PolkitSubject<'_>,
        action_id: &str,
        details: HashMap<&str, &str>,
        flags: u32,
        cancellation_id: &str,
    ) -> zbus::Result<AuthorizationResult>;
}

/// Errors produced when verifying Polkit authorization.
#[derive(Debug, Error)]
pub enum PolkitError {
    #[error("missing D-Bus sender header for Polkit authorization")]
    MissingSender,

    #[error("Polkit authorization denied for action `{action_id}` (challenge={is_challenge})")]
    NotAuthorized {
        action_id: &'static str,
        is_challenge: bool,
    },

    #[error("Polkit D-Bus authority query failed: {0}")]
    Dbus(#[from] zbus::Error),
}

impl From<PolkitError> for zbus::fdo::Error {
    fn from(err: PolkitError) -> Self {
        match err {
            PolkitError::MissingSender | PolkitError::NotAuthorized { .. } => {
                zbus::fdo::Error::AccessDenied(err.to_string())
            }
            PolkitError::Dbus(e) => {
                zbus::fdo::Error::Failed(format!("polkit authority error: {e}"))
            }
        }
    }
}

/// Verify that D-Bus caller `sender` is authorized for `action` via `polkitd`.
///
/// Always fails closed on any D-Bus error or `is_authorized == false`.
pub async fn check_authorization(
    connection: &zbus::Connection,
    sender: &str,
    action: HelperAction,
    details: HashMap<&str, &str>,
) -> Result<(), PolkitError> {
    if sender.trim().is_empty() {
        return Err(PolkitError::MissingSender);
    }

    let proxy = PolkitAuthorityProxy::new(connection).await?;
    let subject = PolkitSubject::system_bus_name(sender);
    let result = proxy
        .check_authorization(
            subject,
            action.action_id(),
            details,
            ALLOW_USER_INTERACTION,
            "",
        )
        .await?;

    if result.is_authorized {
        Ok(())
    } else {
        Err(PolkitError::NotAuthorized {
            action_id: action.action_id(),
            is_challenge: result.is_challenge,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Type;

    #[test]
    fn polkit_wire_signatures_match_freedesktop_spec() {
        assert_eq!(PolkitSubject::SIGNATURE, "(sa{sv})");
        assert_eq!(AuthorizationResult::SIGNATURE, "(bba{ss})");
        assert_eq!(ALLOW_USER_INTERACTION, 1);
    }

    #[test]
    fn polkit_subject_constructs_system_bus_name() {
        let subj = PolkitSubject::system_bus_name(":1.42");
        assert_eq!(subj.subject_kind, "system-bus-name");
        assert_eq!(subj.subject_details.len(), 1);
        assert!(subj.subject_details.contains_key("name"));
    }

    #[test]
    fn all_helper_actions_have_canonical_dev_boreal_ids() {
        let all = [
            (HelperAction::DnfInspect, "dev.boreal.helper.dnf.inspect"),
            (
                HelperAction::DnfHistoryUndo,
                "dev.boreal.helper.dnf.history-undo",
            ),
            (
                HelperAction::DnfHistoryRollback,
                "dev.boreal.helper.dnf.history-rollback",
            ),
            (HelperAction::RepoManage, "dev.boreal.helper.repo.manage"),
            (HelperAction::RepoCopr, "dev.boreal.helper.repo.copr"),
            (HelperAction::DnfStageRpm, "dev.boreal.helper.dnf.stage-rpm"),
            (
                HelperAction::BootcInspect,
                "dev.boreal.helper.bootc.inspect",
            ),
            (
                HelperAction::BootcUpgrade,
                "dev.boreal.helper.bootc.upgrade",
            ),
            (HelperAction::BootcSwitch, "dev.boreal.helper.bootc.switch"),
            (
                HelperAction::BootcRollback,
                "dev.boreal.helper.bootc.rollback",
            ),
            (
                HelperAction::SysextManage,
                "dev.boreal.helper.sysext.manage",
            ),
        ];
        for (action, expected) in all {
            assert_eq!(action.action_id(), expected);
            assert!(action.action_id().starts_with("dev.boreal.helper."));
        }
    }
}
