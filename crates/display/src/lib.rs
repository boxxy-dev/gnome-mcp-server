//! Mutter `DisplayConfig`, Screen/Keyboard Brightness, Night Light, and Idle Inhibition.

use futures_util::future::BoxFuture;
use gio::prelude::*;
use gnome_mcp_core::dbus::dict_bool;
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, PolicyGuard, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use zbus::{OwnedVariant, Variant};

pub const MONITORS_TOPOLOGY_URI: &str = "gnome://monitors/topology";
const COLOR_SCHEMA: &str = "org.gnome.settings-daemon.plugins.color";

type RawModeTuple = (
    String,
    i32,
    i32,
    f64,
    f64,
    Vec<f64>,
    HashMap<String, OwnedVariant>,
);
type RawMonitorTuple = (
    (String, String, String, String),
    Vec<RawModeTuple>,
    HashMap<String, OwnedVariant>,
);
type RawLogicalMonitorTuple = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<(String, String, String, String)>,
    HashMap<String, OwnedVariant>,
);
type RawDisplayConfigState = (
    u32,
    Vec<RawMonitorTuple>,
    Vec<RawLogicalMonitorTuple>,
    HashMap<String, OwnedVariant>,
);

type ApplyMonitorAttachment<'a> = (String, String, HashMap<&'a str, Variant<'a>>);
type ApplyLogicalMonitor<'a> = (i32, i32, f64, u32, bool, Vec<ApplyMonitorAttachment<'a>>);

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DisplayModeInfo {
    pub mode_id: String,
    pub width: i32,
    pub height: i32,
    pub refresh_rate_hz: f64,
    pub preferred_scale: f64,
    pub supported_scales: Vec<f64>,
    pub is_current: bool,
    pub is_preferred: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PhysicalMonitorInfo {
    pub connector: String,
    pub vendor: String,
    pub product: String,
    pub display_name: Option<String>,
    pub is_builtin: bool,
    pub current_mode: Option<DisplayModeInfo>,
    pub available_modes_count: usize,
    pub top_modes: Vec<DisplayModeInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LogicalMonitorInfo {
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: String,
    pub primary: bool,
    pub connectors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DisplayTopologyOutput {
    pub serial: u32,
    pub physical_monitors: Vec<PhysicalMonitorInfo>,
    pub logical_monitors: Vec<LogicalMonitorInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ConfigureSingleMonitorParams {
    /// Target connector name from `display_get_topology` (e.g., `"eDP-1"`, `"DP-1"`, `"HDMI-1"`).
    pub connector: String,
    /// Optional `mode_id` from `top_modes` (defaults to the monitor's current mode).
    pub mode_id: Option<String>,
    /// Optional logical scale factor (e.g., `1.0`, `1.25`, `1.5`, `2.0`).
    pub scale: Option<f64>,
    /// Optional rotation: `"normal"`, `"90"`, `"180"`, or `"270"`.
    pub transform: Option<String>,
    /// Persist configuration permanently (`false` = temporary apply with Mutter confirmation safety).
    #[serde(default)]
    pub persistent: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BrightnessOutput {
    pub screen_brightness_percent: Option<i32>,
    pub keyboard_brightness_percent: Option<i32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SetBrightnessParams {
    /// Screen backlight percentage (`1..=100`).
    pub screen_percent: Option<i32>,
    /// Keyboard backlight percentage (`0..=100`).
    pub keyboard_percent: Option<i32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct NightLightParams {
    /// Enable or disable Night Light. Omit to inspect read-only.
    pub enabled: Option<bool>,
    /// Color temperature in Kelvin (`1700..=4700`, lower = warmer amber).
    pub temperature_kelvin: Option<u32>,
    /// Follow automatic sunset-to-sunrise schedule.
    pub schedule_automatic: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NightLightOutput {
    pub enabled: bool,
    pub temperature_kelvin: u32,
    pub schedule_automatic: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct InhibitIdleParams {
    /// Human-readable explanation shown in GNOME for why idle/suspend is inhibited.
    pub reason: String,
    /// Also inhibit system suspend (`true` by default) in addition to screen blanking/idle.
    pub inhibit_suspend: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InhibitIdleOutput {
    pub cookie: u32,
    pub reason: String,
    pub active_cookies: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct UninhibitIdleParams {
    /// Specific cookie returned by `session_inhibit_idle`, or omit to release ALL cookies held by this server.
    pub cookie: Option<u32>,
}

#[rmcp::tool(
    name = "display_get_topology",
    description = "Inspect connected physical monitors, resolutions, refresh rates, supported scales, orientations, and logical multi-monitor layout via org.gnome.Mutter.DisplayConfig.",
    annotations(
        title = "Get GNOME Display Topology",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn display_get_topology(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<DisplayTopologyOutput>> {
    Ok(Json(fetch_topology(&state).await?))
}

#[rmcp::tool(
    name = "display_configure_monitors",
    description = "Update resolution/refresh mode, scale factor, or orientation for a connected monitor via org.gnome.Mutter.DisplayConfig (preserve-safe across multi-monitor layouts).",
    annotations(
        title = "Configure Monitor Mode or Scale",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn display_configure_monitors(
    AppState(state): AppState,
    Parameters(params): Parameters<ConfigureSingleMonitorParams>,
) -> GnomeMcpResult<Json<DisplayTopologyOutput>> {
    state
        .policy()
        .require_mutation_allowed("display_configure_monitors")?;
    let conn = state.dbus.session().await?;
    let proxy = display_config_proxy(&conn).await?;
    let raw: RawDisplayConfigState =
        DbusHub::with_timeout("GetCurrentState", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy.call_method("GetCurrentState", &()).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    let (serial, monitors, logical_monitors, _) = raw;
    let target_conn = params.connector.trim();

    let phys = monitors
        .iter()
        .find(|((c, _, _, _), _, _)| c == target_conn)
        .ok_or_else(|| {
            GnomeMcpError::NotFound(format!("connector '{target_conn}' is not connected"))
        })?;

    let chosen_mode_id = if let Some(mid) = params.mode_id.as_deref() {
        let exists = phys.1.iter().any(|m| m.0 == mid);
        if !exists {
            return Err(GnomeMcpError::InvalidParams(format!(
                "mode_id '{mid}' is not supported by connector '{target_conn}'"
            )));
        }
        mid.to_string()
    } else {
        phys.1
            .iter()
            .find(|m| dict_bool(&m.6, "is-current").unwrap_or(false))
            .map(|m| m.0.clone())
            .ok_or_else(|| {
                GnomeMcpError::Internal(format!(
                    "connector '{target_conn}' has no active mode to preserve"
                ))
            })?
    };

    let new_transform = match params.transform.as_deref().map(str::trim) {
        None => None,
        Some("normal" | "0") => Some(0_u32),
        Some("90") => Some(1_u32),
        Some("180") => Some(2_u32),
        Some("270") => Some(3_u32),
        Some(other) => {
            return Err(GnomeMcpError::InvalidParams(format!(
                "unsupported transform '{other}'; expected 'normal', '90', '180', or '270'"
            )));
        }
    };

    // Build updated logical monitor payload preserving sibling monitors untouched.
    let mut payload_logical: Vec<ApplyLogicalMonitor<'_>> =
        Vec::with_capacity(logical_monitors.len());
    for (x, y, cur_scale, cur_transform, primary, attached, _) in &logical_monitors {
        let touches_target = attached.iter().any(|(c, _, _, _)| c == target_conn);
        let scale = if touches_target {
            params.scale.unwrap_or(*cur_scale)
        } else {
            *cur_scale
        };
        let transform = if touches_target {
            new_transform.unwrap_or(*cur_transform)
        } else {
            *cur_transform
        };

        let mut new_attached = Vec::with_capacity(attached.len());
        for (conn_name, _, _, _) in attached {
            let mid = if conn_name == target_conn {
                chosen_mode_id.clone()
            } else {
                monitors
                    .iter()
                    .find(|((c, _, _, _), _, _)| c == conn_name)
                    .and_then(|(_, modes, _)| {
                        modes
                            .iter()
                            .find(|m| dict_bool(&m.6, "is-current").unwrap_or(false))
                            .map(|m| m.0.clone())
                    })
                    .unwrap_or_default()
            };
            new_attached.push((conn_name.clone(), mid, HashMap::new()));
        }
        payload_logical.push((*x, *y, scale, transform, *primary, new_attached));
    }

    let method: u32 = if params.persistent { 2 } else { 1 };
    let top_props: HashMap<&str, Variant<'_>> = HashMap::new();
    DbusHub::with_timeout("ApplyMonitorsConfig", DEFAULT_DBUS_TIMEOUT, async {
        proxy
            .call_method(
                "ApplyMonitorsConfig",
                &(serial, method, payload_logical, top_props),
            )
            .await?;
        Ok(())
    })
    .await?;

    Ok(Json(fetch_topology(&state).await?))
}

#[rmcp::tool(
    name = "display_get_brightness",
    description = "Read GNOME screen backlight and keyboard backlight percentages.",
    annotations(
        title = "Get Screen and Keyboard Brightness",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn display_get_brightness(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<BrightnessOutput>> {
    let conn = state.dbus.session().await?;
    Ok(Json(read_brightness(&conn).await))
}

#[rmcp::tool(
    name = "display_set_brightness",
    description = "Set GNOME screen backlight (1..=100%) and/or keyboard backlight (0..=100%).",
    annotations(
        title = "Set Screen or Keyboard Brightness",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn display_set_brightness(
    AppState(state): AppState,
    Parameters(params): Parameters<SetBrightnessParams>,
) -> GnomeMcpResult<Json<BrightnessOutput>> {
    state
        .policy()
        .require_mutation_allowed("display_set_brightness")?;
    let conn = state.dbus.session().await?;

    if let Some(scr) = params.screen_percent {
        let clamped = scr.clamp(1, 100);
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.SettingsDaemon.Power",
            "/org/gnome/SettingsDaemon/Power",
            "org.gnome.SettingsDaemon.Power.Screen",
        )
        .await?;
        proxy.set_property("Brightness", clamped).await?;
    }
    if let Some(kbd) = params.keyboard_percent {
        let clamped = kbd.clamp(0, 100);
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.SettingsDaemon.Power",
            "/org/gnome/SettingsDaemon/Power",
            "org.gnome.SettingsDaemon.Power.Keyboard",
        )
        .await?;
        proxy.set_property("Brightness", clamped).await?;
    }

    Ok(Json(read_brightness(&conn).await))
}

#[rmcp::tool(
    name = "display_night_light",
    description = "Inspect or configure GNOME Night Light (`enabled`, `temperature_kelvin` 1700..=4700, `schedule_automatic`).",
    annotations(
        title = "Get or Configure Night Light",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn display_night_light(
    AppState(state): AppState,
    Parameters(params): Parameters<NightLightParams>,
) -> GnomeMcpResult<Json<NightLightOutput>> {
    if params.enabled.is_some()
        || params.temperature_kelvin.is_some()
        || params.schedule_automatic.is_some()
    {
        state.policy().check_gsettings_write(COLOR_SCHEMA)?;
    }

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<NightLightOutput> {
        let has_schema = gio::SettingsSchemaSource::default()
            .and_then(|s| s.lookup(COLOR_SCHEMA, true))
            .is_some();
        if !has_schema {
            return Err(GnomeMcpError::NotFound(format!(
                "GSettings schema '{COLOR_SCHEMA}' not installed"
            )));
        }
        let settings = gio::Settings::new(COLOR_SCHEMA);
        if let Some(en) = params.enabled {
            settings
                .set_boolean("night-light-enabled", en)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(temp) = params.temperature_kelvin {
            let clamped = temp.clamp(1700, 4700);
            settings
                .set_uint("night-light-temperature", clamped)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(auto_sched) = params.schedule_automatic {
            settings
                .set_boolean("night-light-schedule-automatic", auto_sched)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        gio::Settings::sync();
        Ok(NightLightOutput {
            enabled: settings.boolean("night-light-enabled"),
            temperature_kelvin: settings.uint("night-light-temperature"),
            schedule_automatic: settings.boolean("night-light-schedule-automatic"),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "session_inhibit_idle",
    description = "Acquire a temporary GNOME Caffeine/Inhibit lease preventing screen blanking and optional suspend (automatically released when the MCP session closes).",
    annotations(
        title = "Inhibit Screen Idle & Suspend",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn session_inhibit_idle(
    AppState(state): AppState,
    Parameters(params): Parameters<InhibitIdleParams>,
) -> GnomeMcpResult<Json<InhibitIdleOutput>> {
    state
        .policy()
        .require_mutation_allowed("session_inhibit_idle")?;
    let reason = if params.reason.trim().is_empty() {
        String::from("Active AI workflow via gnome-mcp-server")
    } else {
        params.reason.trim().to_string()
    };
    // SessionManager flags: 8 = inhibit session idle, 4 = inhibit suspend.
    let flags: u32 = if params.inhibit_suspend.unwrap_or(true) {
        8 | 4
    } else {
        8
    };

    let conn = state.dbus.session().await?;
    let cookie: u32 = DbusHub::with_timeout("session_inhibit_idle", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.SessionManager",
            "/org/gnome/SessionManager",
            "org.gnome.SessionManager",
        )
        .await?;
        let reply = proxy
            .call_method(
                "Inhibit",
                &("gnome-mcp-server", 0_u32, reason.as_str(), flags),
            )
            .await?;
        Ok(reply.body().deserialize()?)
    })
    .await?;

    let active_cookies = {
        let mut guard = state.inhibit_cookies.lock();
        guard.insert(cookie, reason.clone());
        guard.len()
    };

    Ok(Json(InhibitIdleOutput {
        cookie,
        reason,
        active_cookies,
    }))
}

#[rmcp::tool(
    name = "session_uninhibit_idle",
    description = "Release a specific GNOME idle-inhibit cookie or all cookies held by this MCP server.",
    annotations(
        title = "Release Idle Inhibition",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn session_uninhibit_idle(
    AppState(state): AppState,
    Parameters(params): Parameters<UninhibitIdleParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("session_uninhibit_idle")?;
    let to_release: Vec<u32> = {
        let mut guard = state.inhibit_cookies.lock();
        if let Some(c) = params.cookie {
            guard.remove(&c).map_or_default(|_| vec![c])
        } else {
            let all = guard.keys().copied().collect();
            guard.clear();
            all
        }
    };

    if !to_release.is_empty() {
        let conn = state.dbus.session().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.SessionManager",
            "/org/gnome/SessionManager",
            "org.gnome.SessionManager",
        )
        .await?;
        for c in &to_release {
            let _ = proxy.call_method("Uninhibit", &(c,)).await;
        }
    }

    let remaining = state.inhibit_cookies.lock().len();
    Ok(Json(serde_json::json!({
        "released_cookies": to_release,
        "remaining_active_cookies": remaining,
    })))
}

async fn read_brightness(conn: &zbus::Connection) -> BrightnessOutput {
    let screen = if let Ok(p) = zbus::Proxy::new(
        conn,
        "org.gnome.SettingsDaemon.Power",
        "/org/gnome/SettingsDaemon/Power",
        "org.gnome.SettingsDaemon.Power.Screen",
    )
    .await
    {
        p.get_property::<i32>("Brightness")
            .await
            .ok()
            .filter(|v| *v >= 0)
    } else {
        None
    };

    let kbd = if let Ok(p) = zbus::Proxy::new(
        conn,
        "org.gnome.SettingsDaemon.Power",
        "/org/gnome/SettingsDaemon/Power",
        "org.gnome.SettingsDaemon.Power.Keyboard",
    )
    .await
    {
        p.get_property::<i32>("Brightness")
            .await
            .ok()
            .filter(|v| *v >= 0)
    } else {
        None
    };

    BrightnessOutput {
        screen_brightness_percent: screen,
        keyboard_brightness_percent: kbd,
    }
}

async fn display_config_proxy(conn: &zbus::Connection) -> GnomeMcpResult<zbus::Proxy<'static>> {
    Ok(zbus::Proxy::new(
        conn,
        "org.gnome.Mutter.DisplayConfig",
        "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig",
    )
    .await?)
}

async fn fetch_topology(state: &SharedState) -> GnomeMcpResult<DisplayTopologyOutput> {
    let conn = state.dbus.session().await?;
    let proxy = display_config_proxy(&conn).await?;
    let raw: RawDisplayConfigState =
        DbusHub::with_timeout("display_get_topology", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy.call_method("GetCurrentState", &()).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    let (serial, monitors, logical_monitors, _) = raw;
    let physical_monitors = monitors
        .into_iter()
        .map(|((connector, vendor, product, _serial), modes, props)| {
            let display_name = gnome_mcp_core::dbus::dict_string(&props, "display-name");
            let is_builtin = dict_bool(&props, "is-builtin").unwrap_or(false);
            let parsed_modes: Vec<DisplayModeInfo> = modes
                .into_iter()
                .map(
                    |(mode_id, width, height, rr, pref_scale, scales, mprops)| DisplayModeInfo {
                        mode_id,
                        width,
                        height,
                        refresh_rate_hz: (rr * 100.0).round() / 100.0,
                        preferred_scale: pref_scale,
                        supported_scales: scales,
                        is_current: dict_bool(&mprops, "is-current").unwrap_or(false),
                        is_preferred: dict_bool(&mprops, "is-preferred").unwrap_or(false),
                    },
                )
                .collect();
            let current_mode = parsed_modes.iter().find(|m| m.is_current).cloned();
            let available_modes_count = parsed_modes.len();
            let top_modes = parsed_modes.into_iter().take(12).collect();
            PhysicalMonitorInfo {
                connector,
                vendor,
                product,
                display_name,
                is_builtin,
                current_mode,
                available_modes_count,
                top_modes,
            }
        })
        .collect();

    let logical_monitors = logical_monitors
        .into_iter()
        .map(
            |(x, y, scale, transform, primary, attached, _)| LogicalMonitorInfo {
                x,
                y,
                scale,
                transform: decode_transform(transform).to_string(),
                primary,
                connectors: attached.into_iter().map(|(c, _, _, _)| c).collect(),
            },
        )
        .collect();

    Ok(DisplayTopologyOutput {
        serial,
        physical_monitors,
        logical_monitors,
    })
}

const fn decode_transform(t: u32) -> &'static str {
    match t {
        0 => "normal",
        1 => "90",
        2 => "180",
        3 => "270",
        4 => "flipped",
        5 => "flipped-90",
        6 => "flipped-180",
        7 => "flipped-270",
        _ => "unknown",
    }
}

#[derive(Debug, Default)]
pub struct DisplayDomain;

impl DomainModule for DisplayDomain {
    fn id(&self) -> &'static str {
        "display"
    }

    fn description(&self) -> &'static str {
        "Mutter DisplayConfig monitor topology/scaling, brightness, Night Light, and Caffeine idle inhibit"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((display_get_topology_tool_attr(), display_get_topology))
            .with_route((
                display_configure_monitors_tool_attr(),
                display_configure_monitors,
            ))
            .with_route((display_get_brightness_tool_attr(), display_get_brightness))
            .with_route((display_set_brightness_tool_attr(), display_set_brightness))
            .with_route((display_night_light_tool_attr(), display_night_light))
            .with_route((session_inhibit_idle_tool_attr(), session_inhibit_idle))
            .with_route((session_uninhibit_idle_tool_attr(), session_uninhibit_idle))
    }

    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        vec![
            Resource::new(MONITORS_TOPOLOGY_URI, "gnome_monitors_topology")
                .with_title("GNOME Monitors Topology")
                .with_description(
                    "Connected physical displays, resolutions, refresh rates, fractional scales, and layout.",
                )
                .with_mime_type("application/json"),
        ]
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        if uri != MONITORS_TOPOLOGY_URI {
            return None;
        }
        Some(Box::pin(async move {
            let topo = fetch_topology(state).await?;
            let body = serde_json::to_string_pretty(&topo)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            Ok(ReadResourceResult::new(vec![
                ResourceContents::text(body, MONITORS_TOPOLOGY_URI)
                    .with_mime_type("application/json"),
            ]))
        }))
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
            let Ok(conn) = state.dbus.session().await else {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Unavailable,
                    detail: String::from("Session D-Bus unavailable"),
                    remediation: None,
                };
            };
            let has_mutter = state
                .dbus
                .bus_has_owner(&conn, "org.gnome.Mutter.DisplayConfig")
                .await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if has_mutter {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Unavailable
                },
                detail: if has_mutter {
                    String::from("org.gnome.Mutter.DisplayConfig active")
                } else {
                    String::from("org.gnome.Mutter.DisplayConfig not active")
                },
                remediation: None,
            }
        })
    }
}
