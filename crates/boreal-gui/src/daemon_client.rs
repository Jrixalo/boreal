// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Lightweight Session D-Bus client for `dev.boreal.Store1` (`/dev/boreal/Store1`).
//!
//! Cold-Start & Zero-Idle-RAM Contract:
//! - NEVER called before Frame-1 paint.
//! - Reuses a cached Session D-Bus connection (`tokio::sync::Mutex`) instead of re-handshaking on
//!   every call, probes `org.freedesktop.DBus.NameHasOwner("dev.boreal.Store1")` FIRST, AND passes
//!   `MethodFlags::NoAutoStart` on every D-Bus method call so `boreald` is NEVER auto-activated
//!   even across a TOCTOU daemon exit window!
//! - When `boreald` is not running (or any D-Bus call fails/times out), every method returns
//!   `None` so callers fall back transparently to local `CatalogDb` / `boreal-backends`.

use boreal_backends::{CoexistenceStatus, TwoLanePlan};
use boreal_core::paths::{SESSION_BUS_NAME, SESSION_BUS_PATH};
use boreal_core::{CatalogStats, HostProfile, TxRecord};
use serde::de::DeserializeOwned;
use std::sync::OnceLock;
use std::time::Duration;
use zbus::proxy::MethodFlags;

const IFACE_CATALOG: &str = "dev.boreal.Store1.Catalog";
const IFACE_UPDATES: &str = "dev.boreal.Store1.Updates";
const IFACE_TRANSACTIONS: &str = "dev.boreal.Store1.Transactions";

const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const CALL_TIMEOUT: Duration = Duration::from_millis(1500);
const LONG_CALL_TIMEOUT: Duration = Duration::from_secs(15);
const SYNC_CALL_TIMEOUT: Duration = Duration::from_secs(120);

static SESSION_CONN: OnceLock<tokio::sync::Mutex<Option<zbus::Connection>>> = OnceLock::new();

fn session_conn_cell() -> &'static tokio::sync::Mutex<Option<zbus::Connection>> {
    SESSION_CONN.get_or_init(|| tokio::sync::Mutex::new(None))
}

async fn get_or_connect_session() -> Option<zbus::Connection> {
    let mut guard = session_conn_cell().lock().await;
    if let Some(ref conn) = *guard {
        return Some(conn.clone());
    }
    match tokio::time::timeout(PROBE_TIMEOUT, zbus::Connection::session()).await {
        Ok(Ok(conn)) => {
            *guard = Some(conn.clone());
            Some(conn)
        }
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "session D-Bus unavailable");
            None
        }
        Err(_) => {
            tracing::debug!("session D-Bus connection timed out");
            None
        }
    }
}

async fn clear_cached_session() {
    let mut guard = session_conn_cell().lock().await;
    *guard = None;
}

/// Stateless helper querying an already-running `boreald` session daemon without auto-starting it.
#[derive(Debug, Default, Clone, Copy)]
pub struct DaemonClient;

impl DaemonClient {
    /// Returns `true` strictly if `dev.boreal.Store1` ALREADY has an active bus owner.
    /// Never triggers D-Bus activation and returns `false` on timeout or missing session bus.
    pub async fn is_running() -> bool {
        Self::connect_if_running().await.is_some()
    }

    /// Fetch `CatalogStats` from `dev.boreal.Store1.Catalog.CatalogStats` if `boreald` is running.
    pub async fn catalog_stats_if_running() -> Option<CatalogStats> {
        call_json_if_running(IFACE_CATALOG, "CatalogStats", &(), CALL_TIMEOUT).await
    }

    /// Fetch `HostProfile` from `dev.boreal.Store1.Catalog.GetHostProfile` if `boreald` is running.
    pub async fn get_host_profile_if_running() -> Option<HostProfile> {
        call_json_if_running(IFACE_CATALOG, "GetHostProfile", &(), CALL_TIMEOUT).await
    }

    /// Trigger a catalog sync via `dev.boreal.Store1.Catalog.TriggerSync(force)` if `boreald` is running.
    pub async fn trigger_sync_if_running(force: bool) -> Option<Result<String, String>> {
        let conn = Self::connect_if_running().await?;
        let proxy = match zbus::Proxy::new(&conn, SESSION_BUS_NAME, SESSION_BUS_PATH, IFACE_CATALOG)
            .await
        {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create Catalog proxy");
                return None;
            }
        };
        let args = (force,);
        let call = proxy.call_with_flags::<_, _, String>(
            "TriggerSync",
            MethodFlags::NoAutoStart.into(),
            &args,
        );
        match tokio::time::timeout(SYNC_CALL_TIMEOUT, call).await {
            Ok(Ok(Some(summary))) => Some(Ok(summary)),
            Ok(Ok(None)) => Some(Ok("Catalog sync finished".to_string())),
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "boreald TriggerSync call failed");
                Some(Err(err.to_string()))
            }
            Err(_) => {
                tracing::warn!("boreald TriggerSync timed out after 120s");
                Some(Err("boreald TriggerSync timed out after 120s".to_string()))
            }
        }
    }

    /// Fetch the reconciled Two-Lane update plan from `dev.boreal.Store1.Updates.GetUpdatePlan`
    /// if `boreald` is already running.
    pub async fn get_update_plan_if_running() -> Option<TwoLanePlan> {
        call_json_if_running(IFACE_UPDATES, "GetUpdatePlan", &(), LONG_CALL_TIMEOUT).await
    }

    /// Fetch desktop store coexistence status from `dev.boreal.Store1.Updates.GetCoexistenceStatus`
    /// if `boreald` is already running.
    pub async fn get_coexistence_status_if_running() -> Option<CoexistenceStatus> {
        call_json_if_running(IFACE_UPDATES, "GetCoexistenceStatus", &(), CALL_TIMEOUT).await
    }

    /// List durable transactions from `dev.boreal.Store1.Transactions.ListQueue` if `boreald` is running.
    pub async fn list_queue_if_running() -> Option<Vec<TxRecord>> {
        call_json_if_running(IFACE_TRANSACTIONS, "ListQueue", &(), CALL_TIMEOUT).await
    }

    /// Cancel an active transaction via `dev.boreal.Store1.Transactions.CancelTx` if `boreald` is running.
    pub async fn cancel_tx_if_running(tx_id: &str) -> Option<(bool, String)> {
        let conn = Self::connect_if_running().await?;
        let proxy = match zbus::Proxy::new(
            &conn,
            SESSION_BUS_NAME,
            SESSION_BUS_PATH,
            IFACE_TRANSACTIONS,
        )
        .await
        {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create Transactions proxy for CancelTx");
                return None;
            }
        };
        let args = (tx_id,);
        let call = proxy.call_with_flags::<_, _, (bool, String)>(
            "CancelTx",
            MethodFlags::NoAutoStart.into(),
            &args,
        );
        match tokio::time::timeout(CALL_TIMEOUT, call).await {
            Ok(Ok(Some(res))) => Some(res),
            Ok(Ok(None)) => None,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, tx_id, "boreald CancelTx failed");
                None
            }
            Err(_) => {
                tracing::warn!(tx_id, "boreald CancelTx timed out");
                None
            }
        }
    }

    /// Connect to the Session D-Bus (reusing cached connection) and verify `dev.boreal.Store1`
    /// already has an owner.
    async fn connect_if_running() -> Option<zbus::Connection> {
        let conn = get_or_connect_session().await?;
        let probe = async {
            let dbus = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
            let bus_name = SESSION_BUS_NAME.try_into().ok()?;
            match dbus.name_has_owner(bus_name).await {
                Ok(true) => Some(conn.clone()),
                Ok(false) => None,
                Err(err) => {
                    tracing::debug!(error = %err, "NameHasOwner probe failed; clearing cached bus");
                    clear_cached_session().await;
                    None
                }
            }
        };
        tokio::time::timeout(PROBE_TIMEOUT, probe)
            .await
            .ok()
            .flatten()
    }
}

async fn call_json_if_running<T, B>(
    interface: &str,
    method: &str,
    body: &B,
    timeout: Duration,
) -> Option<T>
where
    T: DeserializeOwned,
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    let conn = DaemonClient::connect_if_running().await?;
    let proxy = match zbus::Proxy::new(&conn, SESSION_BUS_NAME, SESSION_BUS_PATH, interface).await {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!(interface, method, error = %err, "failed to create D-Bus proxy");
            return None;
        }
    };
    let call = proxy.call_with_flags::<_, _, String>(method, MethodFlags::NoAutoStart.into(), body);
    let raw = match tokio::time::timeout(timeout, call).await {
        Ok(Ok(Some(raw))) => raw,
        Ok(Ok(None)) => return None,
        Ok(Err(err)) => {
            tracing::debug!(interface, method, error = %err, "D-Bus method call failed");
            return None;
        }
        Err(_) => {
            tracing::warn!(interface, method, "D-Bus method call timed out");
            return None;
        }
    };
    match serde_json::from_str(&raw) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            tracing::warn!(interface, method, error = %err, "failed to deserialize D-Bus JSON payload");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbus_constants_match_boreal_core_contract() {
        assert_eq!(SESSION_BUS_NAME, "dev.boreal.Store1");
        assert_eq!(SESSION_BUS_PATH, "/dev/boreal/Store1");
        assert_eq!(IFACE_CATALOG, "dev.boreal.Store1.Catalog");
        assert_eq!(IFACE_UPDATES, "dev.boreal.Store1.Updates");
        assert_eq!(IFACE_TRANSACTIONS, "dev.boreal.Store1.Transactions");
    }

    #[test]
    fn probe_never_panics_when_daemon_absent() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let _active = rt.block_on(DaemonClient::is_running());
    }
}
