//! GNOME Window, Workspace, Snapping/Tiling, and Overview management.

use futures_util::future::BoxFuture;
use gnome_mcp_core::dbus::{dict_bool, dict_i32, dict_string, dict_u64};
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

pub const WINDOWS_LAYOUT_URI: &str = "gnome://windows/layout";

const ALLOWED_SNAP_POSITIONS: &[&str] = &[
    "left",
    "right",
    "top",
    "bottom",
    "top_left",
    "top_right",
    "bottom_left",
    "bottom_right",
    "center",
];

const ALLOWED_WINDOW_STATES: &[&str] = &[
    "minimize",
    "unminimize",
    "maximize",
    "unmaximize",
    "fullscreen",
    "unfullscreen",
    "pin",
    "unpin",
    "stick",
    "unstick",
];

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u64,
    pub title: String,
    pub wm_class: String,
    pub gtk_app_id: String,
    pub workspace: i32,
    pub monitor: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub focused: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub above: bool,
    pub on_all_workspaces: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WindowListOutput {
    pub backend: String,
    pub count: usize,
    pub windows: Vec<WindowInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WindowFilterParams {
    /// Optional case-insensitive filter matched against title, `wm_class`, or `gtk_app_id`.
    pub filter: Option<String>,
    /// Optional workspace index filter (0-based).
    pub workspace: Option<i32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WindowIdParams {
    /// Numeric window ID obtained from `window_list`.
    pub window_id: u64,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WindowMoveResizeParams {
    pub window_id: u64,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WindowSnapParams {
    pub window_id: u64,
    /// Snap target: `left`, `right`, `top`, `bottom`, `top_left`, `top_right`, `bottom_left`, `bottom_right`, or `center`.
    pub position: String,
    /// Optional target monitor index (defaults to the window's current monitor).
    pub monitor: Option<i32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WindowSetStateParams {
    pub window_id: u64,
    /// State transition: `minimize`, `unminimize`, `maximize`, `unmaximize`, `fullscreen`, `unfullscreen`, `pin`, `unpin`, `stick`, or `unstick`.
    pub state_action: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WorkspaceSwitchParams {
    /// 0-based workspace index.
    pub workspace: i32,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WorkspaceMoveWindowParams {
    pub window_id: u64,
    /// 0-based destination workspace index (or monitor index when `to_monitor = true`).
    pub workspace: i32,
    /// Also switch focus to the destination workspace immediately.
    #[serde(default)]
    pub follow: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct OverviewToggleParams {
    /// Target state: `"toggle"`, `"show"`, `"hide"`, or `"app_grid"`.
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceInfo {
    pub index: i32,
    pub active: bool,
    pub window_count: i32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WindowMutationOutput {
    pub window_id: u64,
    pub ok: bool,
    pub status: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

#[rmcp::tool(
    name = "window_list",
    description = "List open GNOME windows with numeric IDs, titles, WM classes, workspaces, monitors, frame geometry, and focus/maximize states.",
    annotations(
        title = "List Open GNOME Windows",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_list(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowFilterParams>,
) -> GnomeMcpResult<Json<WindowListOutput>> {
    let (backend, mut windows) = fetch_windows(&state).await?;
    if let Some(ws) = params.workspace {
        windows.retain(|w| w.workspace == ws || w.on_all_workspaces);
    }
    if let Some(f) = params
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let fl = f.to_ascii_lowercase();
        windows.retain(|w| {
            w.title.to_ascii_lowercase().contains(&fl)
                || w.wm_class.to_ascii_lowercase().contains(&fl)
                || w.gtk_app_id.to_ascii_lowercase().contains(&fl)
        });
    }
    Ok(Json(WindowListOutput {
        backend,
        count: windows.len(),
        windows,
    }))
}

#[rmcp::tool(
    name = "window_get",
    description = "Inspect full geometry and state of a single GNOME window by its numeric window_id.",
    annotations(
        title = "Inspect Single Window",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_get(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowIdParams>,
) -> GnomeMcpResult<Json<WindowInfo>> {
    let (_, windows) = fetch_windows(&state).await?;
    let win = windows
        .into_iter()
        .find(|w| w.id == params.window_id)
        .ok_or_else(|| GnomeMcpError::NotFound(format!("window {} not found", params.window_id)))?;
    Ok(Json(win))
}

#[rmcp::tool(
    name = "window_focus",
    description = "Activate and raise a GNOME window by window_id (automatically switching to its workspace and unminimizing if needed).",
    annotations(
        title = "Focus Window",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_focus(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowIdParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state.policy().require_mutation_allowed("window_focus")?;
    act_on_window(&state, params.window_id, "focus", HashMap::new()).await
}

#[rmcp::tool(
    name = "window_move_resize",
    description = "Move and/or resize a GNOME window's frame geometry (`x`, `y`, `width`, `height`).",
    annotations(
        title = "Move or Resize Window",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_move_resize(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowMoveResizeParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state
        .policy()
        .require_mutation_allowed("window_move_resize")?;
    let mut dict: HashMap<&str, Variant<'_>> = HashMap::new();
    if let Some(x) = params.x {
        dict.insert("x", Variant::I32(x));
    }
    if let Some(y) = params.y {
        dict.insert("y", Variant::I32(y));
    }
    if let Some(w) = params.width {
        dict.insert("width", Variant::I32(w));
    }
    if let Some(h) = params.height {
        dict.insert("height", Variant::I32(h));
    }
    act_on_window(&state, params.window_id, "move_resize", dict).await
}

#[rmcp::tool(
    name = "window_snap",
    description = "Snap/tile a GNOME window into a work-area slot: `left`, `right`, `top`, `bottom`, `top_left`, `top_right`, `bottom_left`, `bottom_right`, or `center`.",
    annotations(
        title = "Snap or Tile Window",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_snap(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowSnapParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state.policy().require_mutation_allowed("window_snap")?;
    let pos = params.position.trim().to_ascii_lowercase();
    if !ALLOWED_SNAP_POSITIONS.contains(&pos.as_str()) {
        return Err(GnomeMcpError::InvalidParams(format!(
            "invalid snap position '{pos}'; expected one of: {}",
            ALLOWED_SNAP_POSITIONS.join(", ")
        )));
    }
    let mut dict: HashMap<&str, Variant<'_>> = HashMap::new();
    dict.insert("position", Variant::from(pos.as_str()));
    if let Some(m) = params.monitor {
        dict.insert("monitor", Variant::I32(m));
    }
    act_on_window(&state, params.window_id, "snap", dict).await
}

#[rmcp::tool(
    name = "window_set_state",
    description = "Change a GNOME window's state (`minimize`, `unminimize`, `maximize`, `unmaximize`, `fullscreen`, `unfullscreen`, `pin`, `unpin`, `stick`, `unstick`).",
    annotations(
        title = "Set Window State",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_set_state(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowSetStateParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state
        .policy()
        .require_mutation_allowed("window_set_state")?;
    let action = params.state_action.trim().to_ascii_lowercase();
    if !ALLOWED_WINDOW_STATES.contains(&action.as_str()) {
        return Err(GnomeMcpError::InvalidParams(format!(
            "invalid state_action '{action}'; expected one of: {}",
            ALLOWED_WINDOW_STATES.join(", ")
        )));
    }
    act_on_window(&state, params.window_id, &action, HashMap::new()).await
}

#[rmcp::tool(
    name = "window_close",
    description = "Politely request a GNOME window to close (`Meta.Window.delete`), allowing the app to prompt for unsaved work.",
    annotations(
        title = "Close Window",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn window_close(
    AppState(state): AppState,
    Parameters(params): Parameters<WindowIdParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state.policy().require_mutation_allowed("window_close")?;
    act_on_window(&state, params.window_id, "close", HashMap::new()).await
}

#[rmcp::tool(
    name = "workspace_list",
    description = "List all GNOME Shell workspaces (0-indexed), which workspace is active, and window counts.",
    annotations(
        title = "List GNOME Workspaces",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn workspace_list(AppState(state): AppState) -> GnomeMcpResult<Json<Vec<WorkspaceInfo>>> {
    let proxy = state.dbus.shell_bridge_proxy("workspace_list").await?;
    let raw: Vec<HashMap<String, OwnedVariant>> =
        DbusHub::with_timeout("workspace_list", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy.call_method("ListWorkspaces", &()).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    let workspaces = raw
        .iter()
        .map(|m| WorkspaceInfo {
            index: dict_i32(m, "index").unwrap_or(0),
            active: dict_bool(m, "active").unwrap_or(false),
            window_count: dict_i32(m, "window_count").unwrap_or(0),
        })
        .collect();
    Ok(Json(workspaces))
}

#[rmcp::tool(
    name = "workspace_switch",
    description = "Switch the active GNOME workspace by 0-based index.",
    annotations(
        title = "Switch GNOME Workspace",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn workspace_switch(
    AppState(state): AppState,
    Parameters(params): Parameters<WorkspaceSwitchParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("workspace_switch")?;
    let proxy = state.dbus.shell_bridge_proxy("workspace_switch").await?;
    let ok: bool = DbusHub::with_timeout("workspace_switch", DEFAULT_DBUS_TIMEOUT, async {
        let reply = proxy
            .call_method("SwitchWorkspace", &(params.workspace,))
            .await?;
        Ok(reply.body().deserialize()?)
    })
    .await?;

    if !ok {
        return Err(GnomeMcpError::NotFound(format!(
            "workspace {} does not exist",
            params.workspace
        )));
    }
    Ok(Json(serde_json::json!({
        "switched": true,
        "workspace": params.workspace,
    })))
}

#[rmcp::tool(
    name = "workspace_move_window",
    description = "Move a GNOME window to a target 0-based workspace index, optionally following focus.",
    annotations(
        title = "Move Window to Workspace",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn workspace_move_window(
    AppState(state): AppState,
    Parameters(params): Parameters<WorkspaceMoveWindowParams>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    state
        .policy()
        .require_mutation_allowed("workspace_move_window")?;
    let mut dict: HashMap<&str, Variant<'_>> = HashMap::new();
    dict.insert("workspace", Variant::I32(params.workspace));
    dict.insert("follow", Variant::Bool(params.follow));
    act_on_window(&state, params.window_id, "move_to_workspace", dict).await
}

#[rmcp::tool(
    name = "shell_toggle_overview",
    description = "Show, hide, toggle, or open the App Grid in the GNOME Shell Activities Overview.",
    annotations(
        title = "Control GNOME Activities Overview",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn shell_toggle_overview(
    AppState(state): AppState,
    Parameters(params): Parameters<OverviewToggleParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("shell_toggle_overview")?;
    let target = params.target.as_deref().unwrap_or("toggle").trim();
    let proxy = state
        .dbus
        .shell_bridge_proxy("shell_toggle_overview")
        .await?;
    let visible: bool =
        DbusHub::with_timeout("shell_toggle_overview", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy.call_method("ToggleOverview", &(target,)).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;
    Ok(Json(serde_json::json!({
        "target": target,
        "overview_visible": visible,
    })))
}

async fn act_on_window(
    state: &SharedState,
    window_id: u64,
    action: &str,
    params: HashMap<&str, Variant<'_>>,
) -> GnomeMcpResult<Json<WindowMutationOutput>> {
    let proxy = state.dbus.shell_bridge_proxy("window_action").await?;
    let map: HashMap<String, OwnedVariant> =
        DbusHub::with_timeout("window_action", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy
                .call_method("ActOnWindow", &(window_id, action, params))
                .await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    let ok = dict_bool(&map, "ok").unwrap_or(false);
    let status = dict_string(&map, "status").unwrap_or_else(|| String::from("unknown"));
    if !ok && status == "not_found" {
        return Err(GnomeMcpError::NotFound(format!(
            "window {window_id} not found"
        )));
    }

    Ok(Json(WindowMutationOutput {
        window_id,
        ok,
        status,
        x: dict_i32(&map, "x"),
        y: dict_i32(&map, "y"),
        width: dict_i32(&map, "width"),
        height: dict_i32(&map, "height"),
    }))
}

async fn fetch_windows(state: &SharedState) -> GnomeMcpResult<(String, Vec<WindowInfo>)> {
    if let Ok(proxy) = state.dbus.shell_bridge_proxy("window_list").await {
        let rows: Vec<HashMap<String, OwnedVariant>> =
            DbusHub::with_timeout("window_list", DEFAULT_DBUS_TIMEOUT, async {
                let reply = proxy.call_method("ListWindows", &()).await?;
                Ok(reply.body().deserialize()?)
            })
            .await?;

        let windows = rows
            .iter()
            .filter(|m| !dict_bool(m, "skip_taskbar").unwrap_or(false))
            .map(|m| WindowInfo {
                id: dict_u64(m, "id").unwrap_or(0),
                pid: dict_u64(m, "pid").unwrap_or(0),
                title: dict_string(m, "title").unwrap_or_default(),
                wm_class: dict_string(m, "wm_class").unwrap_or_default(),
                gtk_app_id: dict_string(m, "gtk_app_id").unwrap_or_default(),
                workspace: dict_i32(m, "workspace").unwrap_or(0),
                monitor: dict_i32(m, "monitor").unwrap_or(0),
                x: dict_i32(m, "x").unwrap_or(0),
                y: dict_i32(m, "y").unwrap_or(0),
                width: dict_i32(m, "width").unwrap_or(0),
                height: dict_i32(m, "height").unwrap_or(0),
                focused: dict_bool(m, "focused").unwrap_or(false),
                minimized: dict_bool(m, "minimized").unwrap_or(false),
                maximized: dict_bool(m, "maximized").unwrap_or(false),
                fullscreen: dict_bool(m, "fullscreen").unwrap_or(false),
                above: dict_bool(m, "above").unwrap_or(false),
                on_all_workspaces: dict_bool(m, "on_all_workspaces").unwrap_or(false),
            })
            .collect();
        return Ok((String::from("gnome-shell-bridge"), windows));
    }

    // Graceful zero-extension fallback: inspect running applications via `org.gnome.Shell.Introspect`.
    let conn = state.dbus.session().await?;
    if state
        .dbus
        .bus_has_owner(&conn, "org.gnome.Shell.Introspect")
        .await
        && let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.gnome.Shell.Introspect",
            "/org/gnome/Shell/Introspect",
            "org.gnome.Shell.Introspect",
        )
        .await
        && let Ok(reply) = proxy.call_method("GetWindows", &()).await
        && let Ok(raw) = reply
            .body()
            .deserialize::<HashMap<u64, HashMap<String, OwnedVariant>>>()
    {
        let mut windows: Vec<WindowInfo> = raw
            .into_iter()
            .map(|(id, m)| WindowInfo {
                id,
                pid: 0,
                title: dict_string(&m, "title").unwrap_or_default(),
                wm_class: dict_string(&m, "wm-class").unwrap_or_default(),
                gtk_app_id: dict_string(&m, "app-id").unwrap_or_default(),
                workspace: 0,
                monitor: 0,
                x: 0,
                y: 0,
                width: dict_i32(&m, "width").unwrap_or(0),
                height: dict_i32(&m, "height").unwrap_or(0),
                focused: dict_bool(&m, "has-focus").unwrap_or(false),
                minimized: dict_bool(&m, "is-hidden").unwrap_or(false),
                maximized: false,
                fullscreen: false,
                above: false,
                on_all_workspaces: false,
            })
            .collect();
        windows.sort_by_key(|w| w.id);
        return Ok((String::from("shell-introspect-fallback"), windows));
    }

    Err(GnomeMcpError::ShellBridgeMissing {
        operation: "window_list",
    })
}

#[derive(Debug, Default)]
pub struct WindowsDomain;

impl DomainModule for WindowsDomain {
    fn id(&self) -> &'static str {
        "windows"
    }

    fn description(&self) -> &'static str {
        "GNOME window management, workspaces, 9-way snapping/tiling, and Activities Overview"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((window_list_tool_attr(), window_list))
            .with_route((window_get_tool_attr(), window_get))
            .with_route((window_focus_tool_attr(), window_focus))
            .with_route((window_move_resize_tool_attr(), window_move_resize))
            .with_route((window_snap_tool_attr(), window_snap))
            .with_route((window_set_state_tool_attr(), window_set_state))
            .with_route((window_close_tool_attr(), window_close))
            .with_route((workspace_list_tool_attr(), workspace_list))
            .with_route((workspace_switch_tool_attr(), workspace_switch))
            .with_route((workspace_move_window_tool_attr(), workspace_move_window))
            .with_route((shell_toggle_overview_tool_attr(), shell_toggle_overview))
    }

    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        vec![
            Resource::new(WINDOWS_LAYOUT_URI, "gnome_windows_layout")
                .with_title("GNOME Open Windows Layout")
                .with_description(
                    "Live list of open GNOME windows, workspaces, and frame coordinates.",
                )
                .with_mime_type("application/json"),
        ]
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        if uri != WINDOWS_LAYOUT_URI {
            return None;
        }
        Some(Box::pin(async move {
            let (backend, windows) = fetch_windows(state).await?;
            let payload = serde_json::json!({
                "backend": backend,
                "count": windows.len(),
                "windows": windows,
            });
            let body = serde_json::to_string_pretty(&payload)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            Ok(ReadResourceResult::new(vec![
                ResourceContents::text(body, WINDOWS_LAYOUT_URI).with_mime_type("application/json"),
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
            if state.dbus.is_shell_bridge_active().await {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Ready,
                    detail: format!(
                        "Companion extension active on {}",
                        gnome_mcp_sys_utils::shell_bridge_bus_name()
                    ),
                    remediation: None,
                }
            } else {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Degraded,
                    detail: String::from(
                        "Companion GNOME Shell Bridge extension is not active (zero unsafe_mode required once installed)",
                    ),
                    remediation: Some(String::from(
                        "Run `gnome-mcp-server +extension install && gnome-mcp-server +extension enable`",
                    )),
                }
            }
        })
    }
}
