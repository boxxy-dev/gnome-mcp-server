//! Shared Tokio-native `zbus` connection hub and GNOME Shell Bridge helpers.

use crate::error::{GnomeMcpError, GnomeMcpResult};
use gnome_mcp_sys_utils::dev_mode::SHELL_BRIDGE_OBJECT_PATH;
use gnome_mcp_sys_utils::shell_bridge_bus_name;
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;
use tokio::sync::RwLock;
use zbus::OwnedVariant;

pub const DEFAULT_DBUS_TIMEOUT: Duration = Duration::from_secs(5);
pub const INTERACTIVE_PORTAL_TIMEOUT: Duration = Duration::from_secs(60);
pub const SHELL_BRIDGE_INTERFACE: &str = "dev.boxxy.GnomeMcp.Bridge1";

/// Lazily-initialized Session and System D-Bus connection pool with auto-reconnect on drop/close.
#[derive(Debug, Default)]
pub struct DbusHub {
    session: RwLock<Option<zbus::Connection>>,
    system: RwLock<Option<zbus::Connection>>,
}

impl DbusHub {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a healthy Session D-Bus connection, connecting or reconnecting lazily.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::ServiceUnavailable` if no session bus is reachable.
    pub async fn session(&self) -> GnomeMcpResult<zbus::Connection> {
        {
            let guard = self.session.read().await;
            if let Some(conn) = guard.as_ref() {
                return Ok(conn.clone());
            }
        }
        let mut write_guard = self.session.write().await;
        if let Some(conn) = write_guard.as_ref() {
            return Ok(conn.clone());
        }
        let conn = tokio::time::timeout(DEFAULT_DBUS_TIMEOUT, zbus::Connection::session())
            .await
            .map_err(|_| GnomeMcpError::Timeout {
                operation: "connect_session_dbus",
                seconds: DEFAULT_DBUS_TIMEOUT.as_secs(),
            })?
            .map_err(|e| GnomeMcpError::ServiceUnavailable {
                service: "session-dbus",
                detail: e.to_string(),
            })?;
        *write_guard = Some(conn.clone());
        drop(write_guard);
        Ok(conn)
    }

    /// Returns a healthy System D-Bus connection, connecting lazily.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::ServiceUnavailable` if the system bus cannot be reached.
    pub async fn system(&self) -> GnomeMcpResult<zbus::Connection> {
        {
            let guard = self.system.read().await;
            if let Some(conn) = guard.as_ref() {
                return Ok(conn.clone());
            }
        }
        let mut write_guard = self.system.write().await;
        if let Some(conn) = write_guard.as_ref() {
            return Ok(conn.clone());
        }
        let conn = tokio::time::timeout(DEFAULT_DBUS_TIMEOUT, zbus::Connection::system())
            .await
            .map_err(|_| GnomeMcpError::Timeout {
                operation: "connect_system_dbus",
                seconds: DEFAULT_DBUS_TIMEOUT.as_secs(),
            })?
            .map_err(|e| GnomeMcpError::ServiceUnavailable {
                service: "system-dbus",
                detail: e.to_string(),
            })?;
        *write_guard = Some(conn.clone());
        drop(write_guard);
        Ok(conn)
    }

    /// Non-activating check (`org.freedesktop.DBus.NameHasOwner`) so `+doctor` and capability
    /// probes never accidentally spawn unconfigured D-Bus-activatable daemons.
    pub async fn bus_has_owner(&self, conn: &zbus::Connection, bus_name: &str) -> bool {
        let fut = async {
            let proxy = zbus::fdo::DBusProxy::new(conn).await.ok()?;
            let name = zbus::names::BusName::try_from(bus_name).ok()?;
            proxy.name_has_owner(name).await.ok()
        };
        tokio::time::timeout(Duration::from_secs(2), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// Checks whether a bus name is either currently owned OR registered as D-Bus activatable.
    pub async fn bus_is_available(&self, conn: &zbus::Connection, bus_name: &str) -> bool {
        if self.bus_has_owner(conn, bus_name).await {
            return true;
        }
        let fut = async {
            let proxy = zbus::fdo::DBusProxy::new(conn).await.ok()?;
            let activatable = proxy.list_activatable_names().await.ok()?;
            Some(activatable.iter().any(|n| n.as_str() == bus_name))
        };
        tokio::time::timeout(Duration::from_secs(2), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// Returns `true` if the companion `gnome-mcp-bridge@boxxy.dev` Shell extension is active.
    pub async fn is_shell_bridge_active(&self) -> bool {
        let Ok(conn) = self.session().await else {
            return false;
        };
        let bus = shell_bridge_bus_name();
        self.bus_has_owner(&conn, &bus).await
    }

    /// Builds a `zbus::Proxy` targeting the companion GNOME Shell Bridge extension.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::ShellBridgeMissing` if the extension is not running.
    pub async fn shell_bridge_proxy(
        &self,
        operation: &'static str,
    ) -> GnomeMcpResult<zbus::Proxy<'static>> {
        let conn = self.session().await?;
        let bus = shell_bridge_bus_name();
        if !self.bus_has_owner(&conn, &bus).await {
            return Err(GnomeMcpError::ShellBridgeMissing { operation });
        }
        let proxy =
            zbus::Proxy::new(&conn, bus, SHELL_BRIDGE_OBJECT_PATH, SHELL_BRIDGE_INTERFACE).await?;
        Ok(proxy)
    }

    /// Queries `org.gnome.Shell` `ShellVersion` property when GNOME Shell is running.
    pub async fn gnome_shell_version(&self) -> Option<String> {
        let conn = self.session().await.ok()?;
        if !self.bus_has_owner(&conn, "org.gnome.Shell").await {
            return None;
        }
        let fut = async {
            let proxy = zbus::Proxy::new(
                &conn,
                "org.gnome.Shell",
                "/org/gnome/Shell",
                "org.gnome.Shell",
            )
            .await
            .ok()?;
            proxy.get_property::<String>("ShellVersion").await.ok()
        };
        tokio::time::timeout(Duration::from_secs(2), fut)
            .await
            .ok()
            .flatten()
    }

    /// Helper to wrap any async D-Bus operation in a bounded timeout.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::Timeout` if `duration` elapses.
    pub async fn with_timeout<T, F>(
        operation: &'static str,
        duration: Duration,
        fut: F,
    ) -> GnomeMcpResult<T>
    where
        F: Future<Output = GnomeMcpResult<T>>,
    {
        tokio::time::timeout(duration, fut)
            .await
            .map_err(|_| GnomeMcpError::Timeout {
                operation,
                seconds: duration.as_secs(),
            })?
    }
}

/// Convenience helper for extracting strings from `a{sv}` D-Bus dictionaries.
#[must_use]
pub fn dict_string<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedVariant, S>,
    key: &str,
) -> Option<String> {
    let val = map.get(key)?;
    <&str>::try_from(val)
        .ok()
        .map(ToOwned::to_owned)
        .or_else(|| String::try_from(val.clone()).ok())
}

/// Convenience helper for extracting booleans from `a{sv}` D-Bus dictionaries.
#[must_use]
pub fn dict_bool<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedVariant, S>,
    key: &str,
) -> Option<bool> {
    map.get(key).and_then(|v| bool::try_from(v).ok())
}

/// Convenience helper for extracting `u64` / integer IDs from `a{sv}` D-Bus dictionaries.
#[must_use]
pub fn dict_u64<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedVariant, S>,
    key: &str,
) -> Option<u64> {
    let val = map.get(key)?;
    u64::try_from(val)
        .ok()
        .or_else(|| u32::try_from(val).ok().map(u64::from))
        .or_else(|| i64::try_from(val).ok().and_then(|n| u64::try_from(n).ok()))
        .or_else(|| i32::try_from(val).ok().and_then(|n| u64::try_from(n).ok()))
}

/// Convenience helper for extracting `i32` values from `a{sv}` D-Bus dictionaries.
#[must_use]
pub fn dict_i32<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedVariant, S>,
    key: &str,
) -> Option<i32> {
    let val = map.get(key)?;
    i32::try_from(val)
        .ok()
        .or_else(|| u32::try_from(val).ok().and_then(|n| i32::try_from(n).ok()))
        .or_else(|| i64::try_from(val).ok().and_then(|n| i32::try_from(n).ok()))
}

/// Convenience helper for extracting `f64` values from `a{sv}` D-Bus dictionaries.
#[must_use]
pub fn dict_f64<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedVariant, S>,
    key: &str,
) -> Option<f64> {
    let val = map.get(key)?;
    f64::try_from(val)
        .ok()
        .or_else(|| u32::try_from(val).ok().map(f64::from))
        .or_else(|| i32::try_from(val).ok().map(f64::from))
}
