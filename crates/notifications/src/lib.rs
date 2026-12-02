//! GNOME Desktop Notifications, Do Not Disturb, Screen Lock, and Session State domain.

use futures_util::future::BoxFuture;
use gio::prelude::*;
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
use zbus::Variant;

const NOTIFICATIONS_SCHEMA: &str = "org.gnome.desktop.notifications";

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SendNotificationParams {
    /// Notification title/summary.
    pub summary: String,
    /// Notification body text.
    #[serde(default)]
    pub body: String,
    /// Urgency level: `"low"`, `"normal"` (default), or `"critical"`.
    pub urgency: Option<String>,
    /// Optional freedesktop icon name (e.g., `"dialog-information-symbolic"`).
    pub icon_name: Option<String>,
    /// Optional notification ID to replace in-place (`0` = create new).
    pub replaces_id: Option<u32>,
    /// Expiration timeout in milliseconds (`-1` = GNOME default).
    pub timeout_ms: Option<i32>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SendNotificationOutput {
    pub notification_id: u32,
    pub summary: String,
    pub urgency: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CloseNotificationParams {
    pub notification_id: u32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DndStatusOutput {
    pub do_not_disturb: bool,
    pub show_banners: bool,
    pub show_in_lock_screen: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct DndSetParams {
    /// `true` to silence notification banners (Do Not Disturb ON), `false` to show banners.
    pub enabled: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SessionStatusOutput {
    pub session_type: String,
    pub session_active: Option<bool>,
    pub screen_locked: Option<bool>,
    pub idle_milliseconds: Option<u64>,
    pub inhibited_actions_mask: Option<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SessionPowerActionParams {
    /// Power action: `"logout"`, `"suspend"`, `"reboot"`, or `"poweroff"`.
    pub action: String,
}

#[rmcp::tool(
    name = "notification_send",
    description = "Send a GNOME desktop notification with summary, body, optional icon, and urgency ('low', 'normal', 'critical').",
    annotations(
        title = "Send Desktop Notification",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn notification_send(
    AppState(state): AppState,
    Parameters(params): Parameters<SendNotificationParams>,
) -> GnomeMcpResult<Json<SendNotificationOutput>> {
    state
        .policy()
        .require_mutation_allowed("notification_send")?;
    if params.summary.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "summary must not be empty",
        )));
    }

    let (urgency_label, urgency_byte): (&str, u8) = match params
        .urgency
        .as_deref()
        .unwrap_or("normal")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "low" => ("low", 0),
        "normal" => ("normal", 1),
        "critical" => ("critical", 2),
        other => {
            return Err(GnomeMcpError::InvalidParams(format!(
                "invalid urgency '{other}'; expected 'low', 'normal', or 'critical'"
            )));
        }
    };

    let conn = state.dbus.session().await?;
    let id = DbusHub::with_timeout("notification_send", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await?;

        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("urgency", Variant::U8(urgency_byte));

        let icon = params
            .icon_name
            .as_deref()
            .unwrap_or("dialog-information-symbolic");
        let replaces_id = params.replaces_id.unwrap_or(0);
        let actions: Vec<&str> = Vec::new();
        let expire_timeout = params.timeout_ms.unwrap_or(-1);

        let reply = proxy
            .call_method(
                "Notify",
                &(
                    "GNOME MCP",
                    replaces_id,
                    icon,
                    params.summary.trim(),
                    params.body.as_str(),
                    actions,
                    hints,
                    expire_timeout,
                ),
            )
            .await?;
        let nid: u32 = reply.body().deserialize()?;
        Ok(nid)
    })
    .await?;

    Ok(Json(SendNotificationOutput {
        notification_id: id,
        summary: params.summary.trim().to_string(),
        urgency: urgency_label.to_string(),
    }))
}

#[rmcp::tool(
    name = "notification_close",
    description = "Dismiss an active desktop notification by its numeric notification_id.",
    annotations(
        title = "Close Desktop Notification",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn notification_close(
    AppState(state): AppState,
    Parameters(params): Parameters<CloseNotificationParams>,
) -> GnomeMcpResult<Json<CloseNotificationOutput>> {
    state
        .policy()
        .require_mutation_allowed("notification_close")?;
    let conn = state.dbus.session().await?;
    DbusHub::with_timeout("notification_close", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await?;
        proxy
            .call_method("CloseNotification", &(params.notification_id,))
            .await?;
        Ok(())
    })
    .await?;

    Ok(Json(CloseNotificationOutput {
        closed_id: params.notification_id,
    }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CloseNotificationOutput {
    pub closed_id: u32,
}

#[rmcp::tool(
    name = "notification_dnd_get",
    description = "Check whether GNOME Do Not Disturb mode is currently active.",
    annotations(
        title = "Get Do Not Disturb Status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn notification_dnd_get() -> GnomeMcpResult<Json<DndStatusOutput>> {
    let out = tokio::task::spawn_blocking(read_dnd_sync)
        .await
        .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
    Ok(Json(out))
}

#[rmcp::tool(
    name = "notification_dnd_set",
    description = "Enable or disable GNOME Do Not Disturb mode (`show-banners`).",
    annotations(
        title = "Set Do Not Disturb Mode",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn notification_dnd_set(
    AppState(state): AppState,
    Parameters(params): Parameters<DndSetParams>,
) -> GnomeMcpResult<Json<DndStatusOutput>> {
    state.policy().check_gsettings_write(NOTIFICATIONS_SCHEMA)?;
    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<DndStatusOutput> {
        verify_notifications_schema()?;
        let settings = gio::Settings::new(NOTIFICATIONS_SCHEMA);
        // `show-banners == false` means Do Not Disturb is enabled.
        settings
            .set_boolean("show-banners", !params.enabled)
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        gio::Settings::sync();
        read_dnd_sync()
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
    Ok(Json(out))
}

#[rmcp::tool(
    name = "session_get_status",
    description = "Inspect GNOME session activity, screen lock state, user idle time (ms), and active inhibition flags.",
    annotations(
        title = "Get GNOME Session Status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn session_get_status(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<SessionStatusOutput>> {
    let conn = state.dbus.session().await?;

    let (session_active, inhibited_actions_mask) = if let Ok(proxy) = zbus::Proxy::new(
        &conn,
        "org.gnome.SessionManager",
        "/org/gnome/SessionManager",
        "org.gnome.SessionManager",
    )
    .await
    {
        let active = proxy.get_property::<bool>("SessionIsActive").await.ok();
        let mask = proxy.get_property::<u32>("InhibitedActions").await.ok();
        (active, mask)
    } else {
        (None, None)
    };

    let screen_locked = if let Ok(proxy) = zbus::Proxy::new(
        &conn,
        "org.gnome.ScreenSaver",
        "/org/gnome/ScreenSaver",
        "org.gnome.ScreenSaver",
    )
    .await
    {
        proxy
            .call_method("GetActive", &())
            .await
            .ok()
            .and_then(|r| r.body().deserialize::<bool>().ok())
    } else {
        None
    };

    let idle_milliseconds = if let Ok(proxy) = zbus::Proxy::new(
        &conn,
        "org.gnome.Mutter.IdleMonitor",
        "/org/gnome/Mutter/IdleMonitor/Core",
        "org.gnome.Mutter.IdleMonitor",
    )
    .await
    {
        proxy
            .call_method("GetIdletime", &())
            .await
            .ok()
            .and_then(|r| r.body().deserialize::<u64>().ok())
    } else {
        None
    };

    Ok(Json(SessionStatusOutput {
        session_type: gnome_mcp_sys_utils::session_type().as_str().to_string(),
        session_active,
        screen_locked,
        idle_milliseconds,
        inhibited_actions_mask,
    }))
}

#[rmcp::tool(
    name = "session_lock_screen",
    description = "Immediately lock the GNOME screen via org.gnome.ScreenSaver.",
    annotations(
        title = "Lock GNOME Screen",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn session_lock_screen(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<LockScreenOutput>> {
    state
        .policy()
        .require_mutation_allowed("session_lock_screen")?;
    let conn = state.dbus.session().await?;
    DbusHub::with_timeout("session_lock_screen", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.ScreenSaver",
            "/org/gnome/ScreenSaver",
            "org.gnome.ScreenSaver",
        )
        .await?;
        proxy.call_method("Lock", &()).await?;
        Ok(())
    })
    .await?;

    Ok(Json(LockScreenOutput { locked: true }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct LockScreenOutput {
    pub locked: bool,
}

#[rmcp::tool(
    name = "session_power_action",
    description = "Execute a high-impact GNOME session or system power action ('logout', 'suspend', 'reboot', 'poweroff'). Disabled unless `security.allow_session_power_actions = true`.",
    annotations(
        title = "Session Power Action",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn session_power_action(
    AppState(state): AppState,
    Parameters(params): Parameters<SessionPowerActionParams>,
) -> GnomeMcpResult<Json<PowerActionOutput>> {
    state.policy().check_power_action()?;
    let action = params.action.trim().to_ascii_lowercase();

    match action.as_str() {
        "logout" => {
            let conn = state.dbus.session().await?;
            let proxy = zbus::Proxy::new(
                &conn,
                "org.gnome.SessionManager",
                "/org/gnome/SessionManager",
                "org.gnome.SessionManager",
            )
            .await?;
            // Mode 1 = no confirmation dialog when explicitly invoked via MCP after policy approval.
            proxy.call_method("Logout", &(1_u32,)).await?;
        }
        "suspend" | "reboot" | "poweroff" => {
            let sys = state.dbus.system().await?;
            let proxy = zbus::Proxy::new(
                &sys,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )
            .await?;
            let method = match action.as_str() {
                "suspend" => "Suspend",
                "reboot" => "Reboot",
                _ => "PowerOff",
            };
            proxy.call_method(method, &(true,)).await?;
        }
        other => {
            return Err(GnomeMcpError::InvalidParams(format!(
                "unknown power action '{other}'; expected 'logout', 'suspend', 'reboot', or 'poweroff'"
            )));
        }
    }

    Ok(Json(PowerActionOutput {
        triggered_action: action,
    }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PowerActionOutput {
    pub triggered_action: String,
}

fn verify_notifications_schema() -> GnomeMcpResult<()> {
    let ok = gio::SettingsSchemaSource::default()
        .and_then(|s| s.lookup(NOTIFICATIONS_SCHEMA, true))
        .is_some();
    if !ok {
        return Err(GnomeMcpError::NotFound(format!(
            "GSettings schema '{NOTIFICATIONS_SCHEMA}' not installed"
        )));
    }
    Ok(())
}

fn read_dnd_sync() -> GnomeMcpResult<DndStatusOutput> {
    verify_notifications_schema()?;
    let settings = gio::Settings::new(NOTIFICATIONS_SCHEMA);
    let show_banners = settings.boolean("show-banners");
    let show_in_lock_screen = settings.boolean("show-in-lock-screen");
    Ok(DndStatusOutput {
        do_not_disturb: !show_banners,
        show_banners,
        show_in_lock_screen,
    })
}

#[derive(Debug, Default)]
pub struct NotificationsDomain;

impl DomainModule for NotificationsDomain {
    fn id(&self) -> &'static str {
        "notifications"
    }

    fn description(&self) -> &'static str {
        "Desktop notifications, Do Not Disturb, screen lock, idle monitor, and session state"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((notification_send_tool_attr(), notification_send))
            .with_route((notification_close_tool_attr(), notification_close))
            .with_route((notification_dnd_get_tool_attr(), notification_dnd_get))
            .with_route((notification_dnd_set_tool_attr(), notification_dnd_set))
            .with_route((session_get_status_tool_attr(), session_get_status))
            .with_route((session_lock_screen_tool_attr(), session_lock_screen))
            .with_route((session_power_action_tool_attr(), session_power_action))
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
            let has_notify = state
                .dbus
                .bus_is_available(&conn, "org.freedesktop.Notifications")
                .await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if has_notify {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Degraded
                },
                detail: if has_notify {
                    String::from("org.freedesktop.Notifications & SessionManager reachable")
                } else {
                    String::from("org.freedesktop.Notifications daemon not found on session bus")
                },
                remediation: None,
            }
        })
    }
}
