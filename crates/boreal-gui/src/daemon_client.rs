//! Lightweight Session D-Bus client for `dev.boreal.Store1` (`/dev/boreal/Store1`).
//!
//! Cold-Start & Zero-Idle-RAM Contract:
//! - NEVER called before Frame-1 paint.
//! - Always probes `org.freedesktop.DBus.NameHasOwner("dev.boreal.Store1")` FIRST so calling
//!   any method on [`DaemonClient`] NEVER D-Bus-activates or wakes `boreald` eagerly!
//! - When `boreald` is not running (or any D-Bus call fails/times out), every method returns
//!   `None` so callers fall back transparently to local `CatalogDb` / `boreal-backends`.

use boreal_backends::{CoexistenceStatus, TwoLanePlan};
use boreal_core::paths::{SESSION_BUS_NAME, SESSION_BUS_PATH};
use boreal_core::{CatalogStats, HostProfile, TxRecord};
use serde::de::DeserializeOwned;
use std::time::Duration;

const IFACE_CATALOG: &str = "dev.boreal.Store1.Catalog";
const IFACE_UPDATES: &str = "dev.boreal.Store1.Updates";
const IFACE_TRANSACTIONS: &str = "dev.boreal.Store1.Transactions";

const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const CALL_TIMEOUT: Duration = Duration::from_millis(1200);
const LONG_CALL_TIMEOUT: Duration = Duration::from_secs(15);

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
        let proxy = zbus::Proxy::new(&conn, SESSION_BUS_NAME, SESSION_BUS_PATH, IFACE_CATALOG)
            .await
            .ok()?;
        let res = proxy.call::<_, _, String>("TriggerSync", &(force,)).await;
        Some(res.map_err(|e| e.to_string()))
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

    /// Enqueue a transaction record on `dev.boreal.Store1.Transactions.EnqueuePlan` if `boreald` is running.
    pub async fn enqueue_plan_if_running(
        backend: &str,
        op: &str,
        targets_json: &str,
    ) -> Option<String> {
        let conn = Self::connect_if_running().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            SESSION_BUS_NAME,
            SESSION_BUS_PATH,
            IFACE_TRANSACTIONS,
        )
        .await
        .ok()?;
        let args = (backend, op, targets_json);
        let call = proxy.call::<_, _, String>("EnqueuePlan", &args);
        tokio::time::timeout(CALL_TIMEOUT, call).await.ok()?.ok()
    }

    /// Cancel an active transaction via `dev.boreal.Store1.Transactions.CancelTx` if `boreald` is running.
    #[allow(dead_code)]
    pub async fn cancel_tx_if_running(tx_id: &str) -> Option<(bool, String)> {
        let conn = Self::connect_if_running().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            SESSION_BUS_NAME,
            SESSION_BUS_PATH,
            IFACE_TRANSACTIONS,
        )
        .await
        .ok()?;
        let args = (tx_id,);
        let call = proxy.call::<_, _, (bool, String)>("CancelTx", &args);
        tokio::time::timeout(CALL_TIMEOUT, call).await.ok()?.ok()
    }

    /// Connect to the Session D-Bus and verify `dev.boreal.Store1` already has an owner.
    async fn connect_if_running() -> Option<zbus::Connection> {
        let probe = async {
            let conn = zbus::Connection::session().await.ok()?;
            let dbus = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
            let bus_name = SESSION_BUS_NAME.try_into().ok()?;
            let owned = dbus.name_has_owner(bus_name).await.ok()?;
            if owned { Some(conn) } else { None }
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
    let proxy = zbus::Proxy::new(&conn, SESSION_BUS_NAME, SESSION_BUS_PATH, interface)
        .await
        .ok()?;
    let raw: String = tokio::time::timeout(timeout, proxy.call(method, body))
        .await
        .ok()?
        .ok()?;
    serde_json::from_str(&raw).ok()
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
