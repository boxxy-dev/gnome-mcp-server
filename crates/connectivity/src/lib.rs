//! `NetworkManager`, `BlueZ` + GSD Rfkill Bluetooth/Airplane Mode, and `UPower` + `PowerProfiles`.

use futures_util::future::BoxFuture;
use gnome_mcp_core::dbus::{dict_bool, dict_string, dict_u64};
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use zbus::{OwnedObjectPath, OwnedVariant};

#[derive(Debug, Serialize, JsonSchema)]
pub struct NetworkStatusOutput {
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub connectivity_state: String,
    pub primary_connection_id: Option<String>,
    pub primary_connection_type: Option<String>,
    pub active_connections: Vec<ActiveConnectionSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ActiveConnectionSummary {
    pub id: String,
    pub uuid: String,
    pub connection_type: String,
    pub vpn: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct WifiAccessPoint {
    pub ssid: String,
    pub strength_percent: u8,
    pub frequency_mhz: u32,
    pub secured: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct BoolToggleParams {
    pub enabled: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct NetworkProfileParams {
    /// Saved `NetworkManager` connection profile `id` (name) or `uuid`.
    pub profile: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BluetoothDeviceInfo {
    pub object_path: String,
    pub address: String,
    pub name: String,
    pub icon: Option<String>,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub battery_percentage: Option<u8>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BluetoothStatusOutput {
    pub bluetooth_enabled: Option<bool>,
    pub airplane_mode: Option<bool>,
    pub devices: Vec<BluetoothDeviceInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct BluetoothConnectParams {
    /// Bluetooth MAC address (e.g., `"AA:BB:CC:DD:EE:FF"`) or device alias substring.
    pub device: String,
    /// `true` to connect, `false` to disconnect.
    pub connect: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PowerStatusOutput {
    pub on_battery: Option<bool>,
    pub active_power_profile: Option<String>,
    pub available_power_profiles: Vec<String>,
    pub display_battery: Option<BatterySummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BatterySummary {
    pub percentage: f64,
    pub state: String,
    pub energy_rate_watts: f64,
    pub capacity_health_percent: f64,
    pub time_to_empty_seconds: i64,
    pub time_to_full_seconds: i64,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SetPowerProfileParams {
    /// Target profile: `"performance"`, `"balanced"`, or `"power-saver"`.
    pub profile: String,
}

#[rmcp::tool(
    name = "network_get_status",
    description = "Inspect NetworkManager connectivity state, Wi-Fi radio state, primary link, and active network/VPN profiles.",
    annotations(
        title = "Get NetworkManager Status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn network_get_status(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<NetworkStatusOutput>> {
    let sys = state.dbus.system().await?;
    let nm = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;

    let networking_enabled = nm
        .get_property::<bool>("NetworkingEnabled")
        .await
        .unwrap_or(false);
    let wireless_enabled = nm
        .get_property::<bool>("WirelessEnabled")
        .await
        .unwrap_or(false);
    let conn_code = nm.get_property::<u32>("Connectivity").await.unwrap_or(0);
    let primary_path = nm
        .get_property::<OwnedObjectPath>("PrimaryConnection")
        .await
        .ok();
    let active_paths = nm
        .get_property::<Vec<OwnedObjectPath>>("ActiveConnections")
        .await
        .unwrap_or_default();

    let mut primary_connection_id = None;
    let mut primary_connection_type = None;
    let mut active_connections = Vec::new();

    for path in active_paths {
        if path.as_str() == "/" {
            continue;
        }
        if let Ok(ac) = zbus::Proxy::new(
            &sys,
            "org.freedesktop.NetworkManager",
            path.as_str(),
            "org.freedesktop.NetworkManager.Connection.Active",
        )
        .await
        {
            let id = ac.get_property::<String>("Id").await.unwrap_or_default();
            let uuid = ac.get_property::<String>("Uuid").await.unwrap_or_default();
            let ctype = ac.get_property::<String>("Type").await.unwrap_or_default();
            let vpn = ac.get_property::<bool>("Vpn").await.unwrap_or(false);
            if primary_path.as_ref().is_some_and(|p| p == &path) {
                primary_connection_id = Some(id.clone());
                primary_connection_type = Some(ctype.clone());
            }
            active_connections.push(ActiveConnectionSummary {
                id,
                uuid,
                connection_type: ctype,
                vpn,
            });
        }
    }

    Ok(Json(NetworkStatusOutput {
        networking_enabled,
        wireless_enabled,
        connectivity_state: decode_nm_connectivity(conn_code).to_string(),
        primary_connection_id,
        primary_connection_type,
        active_connections,
    }))
}

#[rmcp::tool(
    name = "network_wifi_list",
    description = "List nearby Wi-Fi access points discovered by NetworkManager sorted by signal strength.",
    annotations(
        title = "List Nearby Wi-Fi Networks",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn network_wifi_list(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<Vec<WifiAccessPoint>>> {
    let sys = state.dbus.system().await?;
    let nm = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;

    let reply = nm.call_method("GetDevices", &()).await?;
    let dev_paths: Vec<OwnedObjectPath> = reply.body().deserialize()?;
    let mut best_by_ssid: HashMap<String, WifiAccessPoint> = HashMap::new();

    for dpath in dev_paths {
        let Ok(dev) = zbus::Proxy::new(
            &sys,
            "org.freedesktop.NetworkManager",
            dpath.as_str(),
            "org.freedesktop.NetworkManager.Device",
        )
        .await
        else {
            continue;
        };
        // DeviceType 2 == NM_DEVICE_TYPE_WIFI
        if dev.get_property::<u32>("DeviceType").await.unwrap_or(0) != 2 {
            continue;
        }
        let Ok(wifi) = zbus::Proxy::new(
            &sys,
            "org.freedesktop.NetworkManager",
            dpath.as_str(),
            "org.freedesktop.NetworkManager.Device.Wireless",
        )
        .await
        else {
            continue;
        };
        let _ = wifi
            .call_method("RequestScan", &(HashMap::<&str, OwnedVariant>::new(),))
            .await;
        let Ok(ap_reply) = wifi.call_method("GetAllAccessPoints", &()).await else {
            continue;
        };
        let ap_paths: Vec<OwnedObjectPath> = ap_reply.body().deserialize().unwrap_or_default();
        for ap_path in ap_paths {
            let Ok(ap) = zbus::Proxy::new(
                &sys,
                "org.freedesktop.NetworkManager",
                ap_path.as_str(),
                "org.freedesktop.NetworkManager.AccessPoint",
            )
            .await
            else {
                continue;
            };
            let Ok(ssid_bytes) = ap.get_property::<Vec<u8>>("Ssid").await else {
                continue;
            };
            let ssid = String::from_utf8_lossy(&ssid_bytes).trim().to_string();
            if ssid.is_empty() {
                continue;
            }
            let strength = ap.get_property::<u8>("Strength").await.unwrap_or(0);
            let freq = ap.get_property::<u32>("Frequency").await.unwrap_or(0);
            let flags = ap.get_property::<u32>("Flags").await.unwrap_or(0);
            let wpa = ap.get_property::<u32>("WpaFlags").await.unwrap_or(0);
            let rsn = ap.get_property::<u32>("RsnFlags").await.unwrap_or(0);
            let secured = flags != 0 || wpa != 0 || rsn != 0;

            let replace = best_by_ssid
                .get(&ssid)
                .is_none_or(|prev| strength > prev.strength_percent);
            if replace {
                best_by_ssid.insert(
                    ssid.clone(),
                    WifiAccessPoint {
                        ssid,
                        strength_percent: strength,
                        frequency_mhz: freq,
                        secured,
                    },
                );
            }
        }
    }

    let mut list: Vec<WifiAccessPoint> = best_by_ssid.into_values().collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.strength_percent));
    Ok(Json(list))
}

#[rmcp::tool(
    name = "network_wifi_set_enabled",
    description = "Enable or disable the GNOME Wi-Fi radio via NetworkManager.",
    annotations(
        title = "Toggle Wi-Fi Radio",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn network_wifi_set_enabled(
    AppState(state): AppState,
    Parameters(params): Parameters<BoolToggleParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("network_wifi_set_enabled")?;
    let sys = state.dbus.system().await?;
    let nm = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;
    nm.set_property("WirelessEnabled", params.enabled).await?;
    Ok(Json(serde_json::json!({
        "wireless_enabled": params.enabled,
    })))
}

#[rmcp::tool(
    name = "network_connection_activate",
    description = "Activate a saved NetworkManager connection profile (Wi-Fi, Ethernet, or VPN) by name or UUID.",
    annotations(
        title = "Activate Saved Network or VPN Profile",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true,
    )
)]
pub async fn network_connection_activate(
    AppState(state): AppState,
    Parameters(params): Parameters<NetworkProfileParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("network_connection_activate")?;
    let sys = state.dbus.system().await?;
    let target = params.profile.trim().to_ascii_lowercase();
    if target.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`profile` must not be empty",
        )));
    }

    let settings_proxy = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager/Settings",
        "org.freedesktop.NetworkManager.Settings",
    )
    .await?;
    let reply = settings_proxy.call_method("ListConnections", &()).await?;
    let conn_paths: Vec<OwnedObjectPath> = reply.body().deserialize()?;

    let mut matched_path: Option<(OwnedObjectPath, String)> = None;
    for cpath in conn_paths {
        let Ok(cproxy) = zbus::Proxy::new(
            &sys,
            "org.freedesktop.NetworkManager",
            cpath.as_str(),
            "org.freedesktop.NetworkManager.Settings.Connection",
        )
        .await
        else {
            continue;
        };
        let Ok(gs) = cproxy.call_method("GetSettings", &()).await else {
            continue;
        };
        let Ok(nested) = gs
            .body()
            .deserialize::<HashMap<String, HashMap<String, OwnedVariant>>>()
        else {
            continue;
        };
        if let Some(conn_sec) = nested.get("connection") {
            let id = dict_string(conn_sec, "id").unwrap_or_default();
            let uuid = dict_string(conn_sec, "uuid").unwrap_or_default();
            if id.to_ascii_lowercase() == target || uuid.to_ascii_lowercase() == target {
                matched_path = Some((cpath, id));
                break;
            }
        }
    }

    let (conn_obj, id) = matched_path.ok_or_else(|| {
        GnomeMcpError::NotFound(format!(
            "saved NetworkManager profile '{}' not found",
            params.profile
        ))
    })?;

    let nm = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;
    let root =
        OwnedObjectPath::try_from("/").map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
    nm.call_method("ActivateConnection", &(conn_obj, root.clone(), root))
        .await?;

    Ok(Json(serde_json::json!({
        "activated_profile": id,
    })))
}

#[rmcp::tool(
    name = "network_connection_deactivate",
    description = "Disconnect an active NetworkManager connection or VPN by name or UUID.",
    annotations(
        title = "Deactivate Active Network or VPN",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn network_connection_deactivate(
    AppState(state): AppState,
    Parameters(params): Parameters<NetworkProfileParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("network_connection_deactivate")?;
    let sys = state.dbus.system().await?;
    let target = params.profile.trim().to_ascii_lowercase();
    let nm = zbus::Proxy::new(
        &sys,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;
    let active_paths = nm
        .get_property::<Vec<OwnedObjectPath>>("ActiveConnections")
        .await?;

    for path in active_paths {
        let Ok(ac) = zbus::Proxy::new(
            &sys,
            "org.freedesktop.NetworkManager",
            path.as_str(),
            "org.freedesktop.NetworkManager.Connection.Active",
        )
        .await
        else {
            continue;
        };
        let id = ac.get_property::<String>("Id").await.unwrap_or_default();
        let uuid = ac.get_property::<String>("Uuid").await.unwrap_or_default();
        if id.to_ascii_lowercase() == target || uuid.to_ascii_lowercase() == target {
            nm.call_method("DeactivateConnection", &(path,)).await?;
            return Ok(Json(serde_json::json!({
                "deactivated_profile": id,
            })));
        }
    }

    Err(GnomeMcpError::NotFound(format!(
        "active connection '{}' not found",
        params.profile
    )))
}

#[rmcp::tool(
    name = "bluetooth_get_status",
    description = "Inspect GNOME Bluetooth & Airplane mode state plus paired/discovered BlueZ devices and peripheral battery levels.",
    annotations(
        title = "Get Bluetooth Status & Devices",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn bluetooth_get_status(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<BluetoothStatusOutput>> {
    let (bluetooth_enabled, airplane_mode) = if let Ok(sess) = state.dbus.session().await
        && let Ok(rfkill) = rfkill_proxy(&sess).await
    {
        let bt_off = rfkill
            .get_property::<bool>("BluetoothAirplaneMode")
            .await
            .ok();
        let air = rfkill.get_property::<bool>("AirplaneMode").await.ok();
        (bt_off.map(|off| !off), air)
    } else {
        (None, None)
    };

    let devices = if let Ok(sys) = state.dbus.system().await {
        read_bluez_devices(&sys).await.unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(Json(BluetoothStatusOutput {
        bluetooth_enabled,
        airplane_mode,
        devices,
    }))
}

#[rmcp::tool(
    name = "bluetooth_set_enabled",
    description = "Enable or disable GNOME Bluetooth radio via org.gnome.SettingsDaemon.Rfkill.",
    annotations(
        title = "Toggle Bluetooth Radio",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn bluetooth_set_enabled(
    AppState(state): AppState,
    Parameters(params): Parameters<BoolToggleParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("bluetooth_set_enabled")?;
    let sess = state.dbus.session().await?;
    let rfkill = rfkill_proxy(&sess).await?;
    rfkill
        .set_property("BluetoothAirplaneMode", !params.enabled)
        .await?;
    Ok(Json(serde_json::json!({
        "bluetooth_enabled": params.enabled,
    })))
}

#[rmcp::tool(
    name = "bluetooth_device_connect",
    description = "Connect or disconnect a paired BlueZ Bluetooth peripheral (headphones, mouse, keyboard) by MAC address or name.",
    annotations(
        title = "Connect or Disconnect Bluetooth Peripheral",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn bluetooth_device_connect(
    AppState(state): AppState,
    Parameters(params): Parameters<BluetoothConnectParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("bluetooth_device_connect")?;
    let sys = state.dbus.system().await?;
    let devices = read_bluez_devices(&sys).await?;
    let q = params.device.trim().to_ascii_lowercase();
    let matched = devices
        .into_iter()
        .find(|d| d.address.to_ascii_lowercase() == q || d.name.to_ascii_lowercase().contains(&q))
        .ok_or_else(|| {
            GnomeMcpError::NotFound(format!("Bluetooth device '{}' not found", params.device))
        })?;

    let method = if params.connect {
        "Connect"
    } else {
        "Disconnect"
    };
    DbusHub::with_timeout("bluetooth_device_connect", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = zbus::Proxy::new(
            &sys,
            "org.bluez",
            matched.object_path.as_str(),
            "org.bluez.Device1",
        )
        .await?;
        proxy.call_method(method, &()).await?;
        Ok(())
    })
    .await?;

    Ok(Json(serde_json::json!({
        "device_name": matched.name,
        "address": matched.address,
        "connected": params.connect,
    })))
}

#[rmcp::tool(
    name = "airplane_mode_set",
    description = "Enable or disable GNOME Airplane Mode via org.gnome.SettingsDaemon.Rfkill.",
    annotations(
        title = "Toggle Airplane Mode",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn airplane_mode_set(
    AppState(state): AppState,
    Parameters(params): Parameters<BoolToggleParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("airplane_mode_set")?;
    let sess = state.dbus.session().await?;
    let rfkill = rfkill_proxy(&sess).await?;
    rfkill.set_property("AirplaneMode", params.enabled).await?;
    Ok(Json(serde_json::json!({
        "airplane_mode": params.enabled,
    })))
}

#[rmcp::tool(
    name = "power_get_status",
    description = "Inspect UPower battery percentage, discharge rate, battery health, and active GNOME power profile (`performance`, `balanced`, `power-saver`).",
    annotations(
        title = "Get Battery & Power Profile Status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn power_get_status(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<PowerStatusOutput>> {
    let sys = state.dbus.system().await?;

    let on_battery = if let Ok(up) = zbus::Proxy::new(
        &sys,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await
    {
        up.get_property::<bool>("OnBattery").await.ok()
    } else {
        None
    };

    let display_battery = if let Ok(dev) = zbus::Proxy::new(
        &sys,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .await
        && dev.get_property::<bool>("IsPresent").await.unwrap_or(false)
    {
        let pct = dev.get_property::<f64>("Percentage").await.unwrap_or(0.0);
        let st = dev.get_property::<u32>("State").await.unwrap_or(0);
        let rate = dev.get_property::<f64>("EnergyRate").await.unwrap_or(0.0);
        let cap = dev.get_property::<f64>("Capacity").await.unwrap_or(100.0);
        let tte = dev.get_property::<i64>("TimeToEmpty").await.unwrap_or(0);
        let ttf = dev.get_property::<i64>("TimeToFull").await.unwrap_or(0);
        Some(BatterySummary {
            percentage: (pct * 10.0).round() / 10.0,
            state: decode_battery_state(st).to_string(),
            energy_rate_watts: (rate * 100.0).round() / 100.0,
            capacity_health_percent: (cap * 10.0).round() / 10.0,
            time_to_empty_seconds: tte,
            time_to_full_seconds: ttf,
        })
    } else {
        None
    };

    let (active_power_profile, available_power_profiles) = read_power_profiles(&sys).await;

    Ok(Json(PowerStatusOutput {
        on_battery,
        active_power_profile,
        available_power_profiles,
        display_battery,
    }))
}

#[rmcp::tool(
    name = "power_set_profile",
    description = "Switch the system power profile (`performance`, `balanced`, or `power-saver`) via PowerProfilesDaemon.",
    annotations(
        title = "Set Power Profile",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn power_set_profile(
    AppState(state): AppState,
    Parameters(params): Parameters<SetPowerProfileParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("power_set_profile")?;
    let prof = params.profile.trim().to_ascii_lowercase();
    if !matches!(prof.as_str(), "performance" | "balanced" | "power-saver") {
        return Err(GnomeMcpError::InvalidParams(format!(
            "invalid power profile '{prof}'; expected 'performance', 'balanced', or 'power-saver'"
        )));
    }
    let sys = state.dbus.system().await?;
    let proxy = power_profiles_proxy(&sys).await?;
    proxy.set_property("ActiveProfile", prof.as_str()).await?;
    Ok(Json(serde_json::json!({
        "active_power_profile": prof,
    })))
}

async fn rfkill_proxy(sess: &zbus::Connection) -> GnomeMcpResult<zbus::Proxy<'static>> {
    Ok(zbus::Proxy::new(
        sess,
        "org.gnome.SettingsDaemon.Rfkill",
        "/org/gnome/SettingsDaemon/Rfkill",
        "org.gnome.SettingsDaemon.Rfkill",
    )
    .await?)
}

async fn power_profiles_proxy(sys: &zbus::Connection) -> GnomeMcpResult<zbus::Proxy<'static>> {
    if let Ok(p) = zbus::Proxy::new(
        sys,
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    )
    .await
        && p.get_property::<String>("ActiveProfile").await.is_ok()
    {
        return Ok(p);
    }
    Ok(zbus::Proxy::new(
        sys,
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    )
    .await?)
}

async fn read_power_profiles(sys: &zbus::Connection) -> (Option<String>, Vec<String>) {
    let Ok(proxy) = power_profiles_proxy(sys).await else {
        return (None, Vec::new());
    };
    let active = proxy.get_property::<String>("ActiveProfile").await.ok();
    let profiles = proxy
        .get_property::<Vec<HashMap<String, OwnedVariant>>>("Profiles")
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| dict_string(&m, "Profile"))
        .collect();
    (active, profiles)
}

async fn read_bluez_devices(sys: &zbus::Connection) -> GnomeMcpResult<Vec<BluetoothDeviceInfo>> {
    type ManagedMap = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;
    let om = zbus::Proxy::new(sys, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager").await?;
    let reply = om.call_method("GetManagedObjects", &()).await?;
    let objects: ManagedMap = reply.body().deserialize()?;

    let mut out = Vec::new();
    for (path, ifaces) in objects {
        let Some(dev) = ifaces.get("org.bluez.Device1") else {
            continue;
        };
        let address = dict_string(dev, "Address").unwrap_or_default();
        if address.is_empty() {
            continue;
        }
        let name = dict_string(dev, "Alias")
            .or_else(|| dict_string(dev, "Name"))
            .unwrap_or_else(|| address.clone());
        let battery_percentage = ifaces
            .get("org.bluez.Battery1")
            .and_then(|b| dict_u64(b, "Percentage"))
            .and_then(|v| u8::try_from(v).ok());

        out.push(BluetoothDeviceInfo {
            object_path: path.to_string(),
            address,
            name,
            icon: dict_string(dev, "Icon"),
            paired: dict_bool(dev, "Paired").unwrap_or(false),
            trusted: dict_bool(dev, "Trusted").unwrap_or(false),
            connected: dict_bool(dev, "Connected").unwrap_or(false),
            battery_percentage,
        });
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

const fn decode_nm_connectivity(code: u32) -> &'static str {
    match code {
        1 => "none",
        2 => "portal",
        3 => "limited",
        4 => "full",
        _ => "unknown",
    }
}

const fn decode_battery_state(code: u32) -> &'static str {
    match code {
        1 => "charging",
        2 => "discharging",
        3 => "empty",
        4 => "fully-charged",
        5 => "pending-charge",
        6 => "pending-discharge",
        _ => "unknown",
    }
}

#[derive(Debug, Default)]
pub struct ConnectivityDomain;

impl DomainModule for ConnectivityDomain {
    fn id(&self) -> &'static str {
        "connectivity"
    }

    fn description(&self) -> &'static str {
        "NetworkManager Wi-Fi/VPN, BlueZ Bluetooth + Rfkill, and UPower/PowerProfiles"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((network_get_status_tool_attr(), network_get_status))
            .with_route((network_wifi_list_tool_attr(), network_wifi_list))
            .with_route((
                network_wifi_set_enabled_tool_attr(),
                network_wifi_set_enabled,
            ))
            .with_route((
                network_connection_activate_tool_attr(),
                network_connection_activate,
            ))
            .with_route((
                network_connection_deactivate_tool_attr(),
                network_connection_deactivate,
            ))
            .with_route((bluetooth_get_status_tool_attr(), bluetooth_get_status))
            .with_route((bluetooth_set_enabled_tool_attr(), bluetooth_set_enabled))
            .with_route((
                bluetooth_device_connect_tool_attr(),
                bluetooth_device_connect,
            ))
            .with_route((airplane_mode_set_tool_attr(), airplane_mode_set))
            .with_route((power_get_status_tool_attr(), power_get_status))
            .with_route((power_set_profile_tool_attr(), power_set_profile))
    }

    fn check_health<'a>(&'a self, state: &'a Arc<SharedState>) -> BoxFuture<'a, DomainHealth> {
        Box::pin(async move {
            if !state.policy().is_domain_enabled(self.id()) {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Disabled,
                    detail: String::from("Disabled in config.toml"),
                    remediation: None,
                };
            }
            let Ok(sys) = state.dbus.system().await else {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Unavailable,
                    detail: String::from("System D-Bus unavailable"),
                    remediation: None,
                };
            };
            let nm = state
                .dbus
                .bus_has_owner(&sys, "org.freedesktop.NetworkManager")
                .await;
            let upower = state
                .dbus
                .bus_is_available(&sys, "org.freedesktop.UPower")
                .await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if nm || upower {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Degraded
                },
                detail: format!("NetworkManager={nm}, UPower={upower}"),
                remediation: None,
            }
        })
    }
}
