//! AT-SPI2 Accessibility Tree inspection, semantic widget actions, and portal `RemoteDesktop` input.

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::remote_desktop::{
    DeviceType, KeyState, NotifyKeyboardKeysymOptions, NotifyPointerButtonOptions, RemoteDesktop,
    SelectDevicesOptions, StartOptions,
};
use futures_util::future::BoxFuture;
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, INTERACTIVE_PORTAL_TIMEOUT, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use zbus::{Address, OwnedObjectPath};

const ATSPI_ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
const ATSPI_REGISTRY_BUS: &str = "org.a11y.atspi.Registry";
/// Hard physical recursion limit protecting against cyclic AT-SPI2 trees when collapsing wrappers.
const MAX_RAW_ATSPI_DEPTH: usize = 48;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct A11yInspectParams {
    /// Optional case-insensitive application or window name filter (e.g., `"Settings"`, `"Boxxy"`, `"Calculator"`).
    pub app_filter: Option<String>,
    /// Maximum semantic tree depth to traverse (`1..=30`, default `12`).
    pub max_depth: Option<usize>,
    /// Maximum total widget nodes returned (`10..=500`, default `180`).
    pub max_nodes: Option<usize>,
    /// Collapse unnamed GTK4/Libadwaita layout wrapper boxes (`generic`, `group`, `panel`, `filler`)
    /// so semantic controls and labels are reached directly (`true` by default).
    pub collapse_wrappers: Option<bool>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct A11yNodeInfo {
    pub bus_name: String,
    pub object_path: String,
    pub depth: usize,
    pub role: String,
    pub name: String,
    pub description: Option<String>,
    pub actions: Vec<String>,
    pub bounds: Option<[i32; 4]>,
    pub children_count: i32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct A11yTreeOutput {
    pub node_count: usize,
    pub truncated: bool,
    pub nodes: Vec<A11yNodeInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct A11yPerformActionParams {
    /// AT-SPI2 peer `bus_name` from `a11y_inspect_window_tree` (e.g., `":1.94"`).
    pub bus_name: String,
    /// AT-SPI2 `object_path` from `a11y_inspect_window_tree` (e.g., `"/org/a11y/atspi/accessible/..."`).
    pub object_path: String,
    /// Operation: `"do_action"` (triggers named or index-0 accessible action), `"grab_focus"`, or `"set_text"`.
    pub operation: String,
    /// Optional action name (e.g., `"click"`, `"activate"`, `"press"`) when `operation == "do_action"`.
    pub action_name: Option<String>,
    /// Text payload when `operation == "set_text"`.
    pub text: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RemoteDesktopInputParams {
    /// Input action: `"key_sym"` (press + release XKB keysym) or `"pointer_button"` (evdev button code, e.g., `272` for left click).
    pub kind: String,
    /// XKB keysym (e.g., `0xff0d` for Return) or evdev button code (`272` = `BTN_LEFT`).
    pub code: i32,
}

#[rmcp::tool(
    name = "a11y_inspect_window_tree",
    description = "Inspect the semantic AT-SPI2 accessibility widget tree of open GNOME/GTK4 applications (roles, labels, bounds, and actionable controls).",
    annotations(
        title = "Inspect AT-SPI2 Accessibility Widget Tree",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn a11y_inspect_window_tree(
    AppState(state): AppState,
    Parameters(params): Parameters<A11yInspectParams>,
) -> GnomeMcpResult<Json<A11yTreeOutput>> {
    let a11y_conn = connect_atspi_bus(&state).await?;
    let max_depth = params.max_depth.unwrap_or(12).clamp(1, 30);
    let max_nodes = params.max_nodes.unwrap_or(180).clamp(10, 500);
    let collapse_wrappers = params.collapse_wrappers.unwrap_or(true);
    let filter = params
        .app_filter
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let root = zbus::Proxy::new(
        &a11y_conn,
        ATSPI_REGISTRY_BUS,
        ATSPI_ROOT_PATH,
        "org.a11y.atspi.Accessible",
    )
    .await?;
    let children_reply = root.call_method("GetChildren", &()).await?;
    let app_refs: Vec<(String, OwnedObjectPath)> = children_reply.body().deserialize()?;

    let mut nodes = Vec::new();
    let mut truncated = false;
    let mut visited: HashSet<(String, String)> = HashSet::new();
    let mut stack: Vec<(String, String, usize, usize)> = Vec::new();

    for (bus, path) in app_refs.into_iter().rev() {
        if bus.is_empty() || path.as_str() == "/org/a11y/atspi/null" {
            continue;
        }
        if let Some(f) = filter.as_deref()
            && !app_matches_filter(&a11y_conn, &bus, path.as_str(), f).await
        {
            continue;
        }
        stack.push((bus, path.to_string(), 0, 0));
    }

    while let Some((bus, path, semantic_depth, raw_depth)) = stack.pop() {
        if raw_depth > MAX_RAW_ATSPI_DEPTH || !visited.insert((bus.clone(), path.clone())) {
            continue;
        }
        if nodes.len() >= max_nodes {
            truncated = true;
            break;
        }
        let allow_children = semantic_depth < max_depth && raw_depth < MAX_RAW_ATSPI_DEPTH;
        let Some((node, children)) =
            inspect_single_node(&a11y_conn, &bus, &path, semantic_depth, allow_children).await
        else {
            continue;
        };

        if collapse_wrappers && should_collapse_wrapper(&node) {
            if allow_children {
                for (cbus, cpath) in children.into_iter().rev() {
                    if !cbus.is_empty() && cpath.as_str() != "/org/a11y/atspi/null" {
                        stack.push((cbus, cpath.to_string(), semantic_depth, raw_depth + 1));
                    }
                }
            }
            continue;
        }

        nodes.push(node);
        if allow_children {
            for (cbus, cpath) in children.into_iter().rev() {
                if !cbus.is_empty() && cpath.as_str() != "/org/a11y/atspi/null" {
                    stack.push((cbus, cpath.to_string(), semantic_depth + 1, raw_depth + 1));
                }
            }
        }
    }

    Ok(Json(A11yTreeOutput {
        node_count: nodes.len(),
        truncated,
        nodes,
    }))
}

#[rmcp::tool(
    name = "a11y_perform_action",
    description = "Execute a semantic AT-SPI2 accessibility operation (`do_action`, `grab_focus`, or `set_text`) on a widget identified via `a11y_inspect_window_tree`.",
    annotations(
        title = "Perform Semantic AT-SPI2 Widget Action",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn a11y_perform_action(
    AppState(state): AppState,
    Parameters(params): Parameters<A11yPerformActionParams>,
) -> GnomeMcpResult<Json<A11yActionOutput>> {
    state
        .policy()
        .require_mutation_allowed("a11y_perform_action")?;
    let a11y_conn = connect_atspi_bus(&state).await?;
    let bus = params.bus_name.trim();
    let path = params.object_path.trim();
    if bus.is_empty() || !path.starts_with('/') {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "valid `bus_name` and `object_path` are required",
        )));
    }

    let op = params.operation.trim().to_ascii_lowercase();
    let ok = DbusHub::with_timeout("a11y_perform_action", DEFAULT_DBUS_TIMEOUT, async {
        match op.as_str() {
            "grab_focus" | "focus" => {
                let comp =
                    zbus::Proxy::new(&a11y_conn, bus, path, "org.a11y.atspi.Component").await?;
                let r = comp.call_method("GrabFocus", &()).await?;
                Ok(r.body().deserialize::<bool>()?)
            }
            "set_text" => {
                let txt = params.text.as_deref().unwrap_or_default();
                let edit =
                    zbus::Proxy::new(&a11y_conn, bus, path, "org.a11y.atspi.EditableText").await?;
                let r = edit.call_method("SetTextContents", &(txt,)).await?;
                Ok(r.body().deserialize::<bool>()?)
            }
            "do_action" | "click" | "activate" => {
                let act = zbus::Proxy::new(&a11y_conn, bus, path, "org.a11y.atspi.Action").await?;
                let count = act.get_property::<i32>("NActions").await.unwrap_or(0);
                if count <= 0 {
                    return Err(GnomeMcpError::NotFound(String::from(
                        "target widget exposes zero AT-SPI2 actions",
                    )));
                }
                let mut target_idx = 0_i32;
                if let Some(wanted) = params.action_name.as_deref() {
                    let wl = wanted.trim().to_ascii_lowercase();
                    for idx in 0..count {
                        if let Ok(r) = act.call_method("GetName", &(idx,)).await
                            && let Ok(nm) = r.body().deserialize::<String>()
                            && nm.to_ascii_lowercase() == wl
                        {
                            target_idx = idx;
                            break;
                        }
                    }
                }
                let r = act.call_method("DoAction", &(target_idx,)).await?;
                Ok(r.body().deserialize::<bool>()?)
            }
            other => Err(GnomeMcpError::InvalidParams(format!(
                "unknown operation '{other}'; expected 'do_action', 'grab_focus', or 'set_text'"
            ))),
        }
    })
    .await?;

    Ok(Json(A11yActionOutput {
        operation: op,
        success: ok,
    }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct A11yActionOutput {
    pub operation: String,
    pub success: bool,
}

#[rmcp::tool(
    name = "input_remote_desktop_action",
    description = "Synthesize a Wayland keyboard keysym or pointer button press/release via GNOME's user-consented org.freedesktop.portal.RemoteDesktop portal. Disabled unless `security.allow_remote_desktop_input = true`.",
    annotations(
        title = "Synthesize Portal RemoteDesktop Input",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn input_remote_desktop_action(
    AppState(state): AppState,
    Parameters(params): Parameters<RemoteDesktopInputParams>,
) -> GnomeMcpResult<Json<A11yActionOutput>> {
    state.policy().check_remote_desktop_input()?;
    let kind = params.kind.trim().to_ascii_lowercase();

    DbusHub::with_timeout(
        "input_remote_desktop_action",
        INTERACTIVE_PORTAL_TIMEOUT,
        async {
            let proxy = RemoteDesktop::new().await.map_err(|e| {
                GnomeMcpError::Internal(format!("RemoteDesktop portal unavailable: {e}"))
            })?;
            let session = proxy
                .create_session(CreateSessionOptions::default())
                .await
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            proxy
                .select_devices(
                    &session,
                    SelectDevicesOptions::default()
                        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER),
                )
                .await
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            let _started = proxy
                .start(&session, None, StartOptions::default())
                .await
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?
                .response()
                .map_err(|e| {
                    GnomeMcpError::PolicyDenied(format!("user declined RemoteDesktop portal: {e}"))
                })?;

            match kind.as_str() {
                "key_sym" => {
                    proxy
                        .notify_keyboard_keysym(
                            &session,
                            params.code,
                            KeyState::Pressed,
                            NotifyKeyboardKeysymOptions::default(),
                        )
                        .await
                        .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                    proxy
                        .notify_keyboard_keysym(
                            &session,
                            params.code,
                            KeyState::Released,
                            NotifyKeyboardKeysymOptions::default(),
                        )
                        .await
                        .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                }
                "pointer_button" => {
                    proxy
                        .notify_pointer_button(
                            &session,
                            params.code,
                            KeyState::Pressed,
                            NotifyPointerButtonOptions::default(),
                        )
                        .await
                        .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                    proxy
                        .notify_pointer_button(
                            &session,
                            params.code,
                            KeyState::Released,
                            NotifyPointerButtonOptions::default(),
                        )
                        .await
                        .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                }
                other => {
                    return Err(GnomeMcpError::InvalidParams(format!(
                        "unsupported kind '{other}'; expected 'key_sym' or 'pointer_button'"
                    )));
                }
            }
            let _ = session.close().await;
            Ok(())
        },
    )
    .await?;

    Ok(Json(A11yActionOutput {
        operation: kind,
        success: true,
    }))
}

async fn connect_atspi_bus(state: &SharedState) -> GnomeMcpResult<zbus::Connection> {
    let sess = state.dbus.session().await?;
    let bus_proxy = zbus::Proxy::new(&sess, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus")
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "org.a11y.Bus",
            detail: e.to_string(),
        })?;
    let reply = bus_proxy
        .call_method("GetAddress", &())
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "org.a11y.Bus.GetAddress",
            detail: e.to_string(),
        })?;
    let addr_str: String = reply.body().deserialize()?;
    let addr: Address = addr_str.parse().map_err(|e| {
        GnomeMcpError::Internal(format!("invalid AT-SPI2 bus address '{addr_str}': {e}"))
    })?;

    zbus::connection::Builder::address(addr)
        .build()
        .await
        .map_err(GnomeMcpError::from)
}

async fn app_matches_filter(
    conn: &zbus::Connection,
    bus: &str,
    path: &str,
    filter_lower: &str,
) -> bool {
    let Ok(p) = zbus::Proxy::new(conn, bus, path, "org.a11y.atspi.Accessible").await else {
        return false;
    };
    let name = p
        .get_property::<String>("Name")
        .await
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.contains(filter_lower) {
        return true;
    }
    let desc = p
        .get_property::<String>("Description")
        .await
        .unwrap_or_default()
        .to_ascii_lowercase();
    desc.contains(filter_lower)
}

fn should_collapse_wrapper(node: &A11yNodeInfo) -> bool {
    node.depth > 1
        && node.name.trim().is_empty()
        && node.description.is_none()
        && node.actions.is_empty()
        && matches!(
            node.role.as_str(),
            "generic"
                | "group"
                | "panel"
                | "filler"
                | "scroll pane"
                | "viewport"
                | "split pane"
                | "layered pane"
                | "section"
        )
}

fn is_text_bearing_role(role: &str) -> bool {
    matches!(
        role,
        "label" | "text" | "entry" | "static" | "paragraph" | "heading" | "list item" | "cell"
    )
}

async fn inspect_single_node(
    conn: &zbus::Connection,
    bus: &str,
    path: &str,
    depth: usize,
    fetch_children: bool,
) -> Option<(A11yNodeInfo, Vec<(String, OwnedObjectPath)>)> {
    let acc = zbus::Proxy::new(conn, bus, path, "org.a11y.atspi.Accessible")
        .await
        .ok()?;
    let mut name = acc.get_property::<String>("Name").await.unwrap_or_default();
    let description = acc
        .get_property::<String>("Description")
        .await
        .ok()
        .filter(|s| !s.is_empty());
    let role = acc
        .call_method("GetRoleName", &())
        .await
        .ok()
        .and_then(|r| r.body().deserialize::<String>().ok())
        .unwrap_or_else(|| String::from("unknown"));
    let children_count = acc.get_property::<i32>("ChildCount").await.unwrap_or(0);

    // GTK4/Libadwaita labels and text entries frequently expose an empty `Accessible.Name`
    // while publishing their visible contents through `org.a11y.atspi.Text`.
    if name.trim().is_empty()
        && is_text_bearing_role(&role)
        && let Ok(txt_proxy) = zbus::Proxy::new(conn, bus, path, "org.a11y.atspi.Text").await
        && let Ok(char_count) = txt_proxy.get_property::<i32>("CharacterCount").await
        && char_count > 0
        && let Ok(reply) = txt_proxy
            .call_method("GetText", &(0_i32, char_count.min(240)))
            .await
        && let Ok(text_val) = reply.body().deserialize::<String>()
        && !text_val.trim().is_empty()
    {
        text_val.trim().clone_into(&mut name);
    }

    let children = if fetch_children && children_count > 0 {
        acc.call_method("GetChildren", &())
            .await
            .ok()
            .and_then(|r| {
                r.body()
                    .deserialize::<Vec<(String, OwnedObjectPath)>>()
                    .ok()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut actions = Vec::new();
    if let Ok(act) = zbus::Proxy::new(conn, bus, path, "org.a11y.atspi.Action").await
        && let Ok(n) = act.get_property::<i32>("NActions").await
    {
        for idx in 0..n.min(6) {
            if let Ok(r) = act.call_method("GetName", &(idx,)).await
                && let Ok(aname) = r.body().deserialize::<String>()
                && !aname.is_empty()
            {
                actions.push(aname);
            }
        }
    }

    let bounds = if let Ok(comp) =
        zbus::Proxy::new(conn, bus, path, "org.a11y.atspi.Component").await
        && let Ok(r) = comp.call_method("GetExtents", &(0_u32,)).await
        && let Ok((x, y, w, h)) = r.body().deserialize::<(i32, i32, i32, i32)>()
        && (w > 0 || h > 0)
    {
        Some([x, y, w, h])
    } else {
        None
    };

    Some((
        A11yNodeInfo {
            bus_name: bus.to_string(),
            object_path: path.to_string(),
            depth,
            role,
            name,
            description,
            actions,
            bounds,
            children_count,
        },
        children,
    ))
}

#[derive(Debug, Default)]
pub struct A11yDomain;

impl DomainModule for A11yDomain {
    fn id(&self) -> &'static str {
        "a11y"
    }

    fn description(&self) -> &'static str {
        "AT-SPI2 semantic desktop widget tree inspection, accessible actions, and portal RemoteDesktop input"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((
                a11y_inspect_window_tree_tool_attr(),
                a11y_inspect_window_tree,
            ))
            .with_route((a11y_perform_action_tool_attr(), a11y_perform_action))
            .with_route((
                input_remote_desktop_action_tool_attr(),
                input_remote_desktop_action,
            ))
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
            let ok = state.dbus.bus_is_available(&conn, "org.a11y.Bus").await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if ok {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Unavailable
                },
                detail: if ok {
                    String::from("org.a11y.Bus AT-SPI2 registry available")
                } else {
                    String::from("org.a11y.Bus not available")
                },
                remediation: (!ok).then(|| String::from("Install at-spi2-core")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wrapper_collapsing_preserves_windows_and_actionable_or_named_widgets() {
        let unnamed_generic = A11yNodeInfo {
            bus_name: String::from(":1.42"),
            object_path: String::from("/org/a11y/atspi/accessible/box1"),
            depth: 3,
            role: String::from("generic"),
            name: String::new(),
            description: None,
            actions: Vec::new(),
            bounds: Some([0, 0, 800, 600]),
            children_count: 1,
        };
        assert!(should_collapse_wrapper(&unnamed_generic));

        let top_window = A11yNodeInfo {
            depth: 1,
            role: String::from("window"),
            name: String::from("Demo App"),
            ..unnamed_generic.clone()
        };
        assert!(!should_collapse_wrapper(&top_window));

        let actionable_row = A11yNodeInfo {
            actions: vec![String::from("activate")],
            ..unnamed_generic.clone()
        };
        assert!(!should_collapse_wrapper(&actionable_row));

        let named_group = A11yNodeInfo {
            role: String::from("group"),
            name: String::from("Sidebar"),
            ..unnamed_generic
        };
        assert!(!should_collapse_wrapper(&named_group));
    }
}
