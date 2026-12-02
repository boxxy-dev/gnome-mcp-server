//! GNOME Shell Extensions lifecycle & diagnostics (`org.gnome.Shell.Extensions`).

use futures_util::future::BoxFuture;
use gnome_mcp_core::dbus::{dict_bool, dict_f64, dict_i32, dict_string};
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
use zbus::OwnedVariant;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExtensionListParams {
    /// Optional filter by `"enabled"`, `"disabled"`, or `"error"`.
    pub state_filter: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ShellExtensionSummary {
    pub uuid: String,
    pub name: String,
    pub state_code: i32,
    pub state_label: String,
    pub enabled: bool,
    pub has_prefs: bool,
    pub has_update: bool,
    pub version: Option<f64>,
    pub error: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExtensionUuidParams {
    /// Extension UUID (e.g., `"gnome-mcp-bridge@boxxy.dev"` or `"boxxy@boxxy.dev"`).
    pub uuid: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExtensionToggleParams {
    pub uuid: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtensionToggleOutput {
    pub uuid: String,
    pub requested_enabled: bool,
    pub success: bool,
}

#[rmcp::tool(
    name = "extension_list",
    description = "List all installed GNOME Shell extensions with UUIDs, active/error states, versions, and error logs.",
    annotations(
        title = "List GNOME Shell Extensions",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn extension_list(
    AppState(state): AppState,
    Parameters(params): Parameters<ExtensionListParams>,
) -> GnomeMcpResult<Json<Vec<ShellExtensionSummary>>> {
    let conn = state.dbus.session().await?;
    let raw: HashMap<String, HashMap<String, OwnedVariant>> =
        DbusHub::with_timeout("extension_list", DEFAULT_DBUS_TIMEOUT, async {
            let proxy = extensions_proxy(&conn).await?;
            let reply = proxy.call_method("ListExtensions", &()).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    let filter = params
        .state_filter
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let mut items: Vec<ShellExtensionSummary> = raw
        .into_iter()
        .map(|(uuid, m)| parse_extension_summary(uuid, &m))
        .filter(|ext| match filter.as_deref() {
            Some("enabled") => ext.enabled,
            Some("disabled") => !ext.enabled,
            Some("error") => ext.state_code == 3 || ext.error.is_some(),
            _ => true,
        })
        .collect();
    items.sort_by(|a, b| a.uuid.cmp(&b.uuid));
    Ok(Json(items))
}

#[rmcp::tool(
    name = "extension_inspect",
    description = "Inspect full metadata and error state of a single GNOME Shell extension by UUID.",
    annotations(
        title = "Inspect GNOME Shell Extension",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn extension_inspect(
    AppState(state): AppState,
    Parameters(params): Parameters<ExtensionUuidParams>,
) -> GnomeMcpResult<Json<ShellExtensionSummary>> {
    let uuid = params.uuid.trim().to_string();
    if uuid.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`uuid` must not be empty",
        )));
    }
    let conn = state.dbus.session().await?;
    let map: HashMap<String, OwnedVariant> =
        DbusHub::with_timeout("extension_inspect", DEFAULT_DBUS_TIMEOUT, async {
            let proxy = extensions_proxy(&conn).await?;
            let reply = proxy
                .call_method("GetExtensionInfo", &(uuid.as_str(),))
                .await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    if map.is_empty() {
        return Err(GnomeMcpError::NotFound(format!(
            "GNOME Shell extension '{uuid}' is not installed"
        )));
    }
    Ok(Json(parse_extension_summary(uuid, &map)))
}

#[rmcp::tool(
    name = "extension_set_enabled",
    description = "Enable or disable an installed GNOME Shell extension by UUID.",
    annotations(
        title = "Enable or Disable Shell Extension",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn extension_set_enabled(
    AppState(state): AppState,
    Parameters(params): Parameters<ExtensionToggleParams>,
) -> GnomeMcpResult<Json<ExtensionToggleOutput>> {
    state
        .policy()
        .require_mutation_allowed("extension_set_enabled")?;
    let uuid = params.uuid.trim().to_string();
    if uuid.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`uuid` must not be empty",
        )));
    }
    let method = if params.enabled {
        "EnableExtension"
    } else {
        "DisableExtension"
    };
    let conn = state.dbus.session().await?;
    let ok: bool = DbusHub::with_timeout("extension_set_enabled", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = extensions_proxy(&conn).await?;
        let reply = proxy.call_method(method, &(uuid.as_str(),)).await?;
        Ok(reply.body().deserialize()?)
    })
    .await?;

    Ok(Json(ExtensionToggleOutput {
        uuid,
        requested_enabled: params.enabled,
        success: ok,
    }))
}

#[rmcp::tool(
    name = "extension_open_prefs",
    description = "Open the Libadwaita preferences window for a GNOME Shell extension.",
    annotations(
        title = "Open Extension Preferences",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn extension_open_prefs(
    AppState(state): AppState,
    Parameters(params): Parameters<ExtensionUuidParams>,
) -> GnomeMcpResult<Json<ExtensionPrefsOutput>> {
    state
        .policy()
        .require_mutation_allowed("extension_open_prefs")?;
    let uuid = params.uuid.trim().to_string();
    let conn = state.dbus.session().await?;
    DbusHub::with_timeout("extension_open_prefs", DEFAULT_DBUS_TIMEOUT, async {
        let proxy = extensions_proxy(&conn).await?;
        let opts: HashMap<&str, OwnedVariant> = HashMap::new();
        proxy
            .call_method("OpenExtensionPrefs", &(uuid.as_str(), "", opts))
            .await?;
        Ok(())
    })
    .await?;
    Ok(Json(ExtensionPrefsOutput { opened_uuid: uuid }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtensionPrefsOutput {
    pub opened_uuid: String,
}

async fn extensions_proxy(conn: &zbus::Connection) -> GnomeMcpResult<zbus::Proxy<'static>> {
    Ok(zbus::Proxy::new(
        conn,
        "org.gnome.Shell.Extensions",
        "/org/gnome/Shell/Extensions",
        "org.gnome.Shell.Extensions",
    )
    .await?)
}

fn parse_extension_summary(
    uuid: String,
    map: &HashMap<String, OwnedVariant>,
) -> ShellExtensionSummary {
    let state_code = dict_f64(map, "state")
        .map(|v| {
            #[allow(clippy::cast_possible_truncation)]
            let code = v as i32;
            code
        })
        .or_else(|| dict_i32(map, "state"))
        .unwrap_or(99);
    let state_label = decode_extension_state(state_code).to_string();
    let error = dict_string(map, "error").filter(|s| !s.trim().is_empty());

    ShellExtensionSummary {
        uuid,
        name: dict_string(map, "name").unwrap_or_default(),
        state_code,
        state_label,
        enabled: state_code == 1 || dict_bool(map, "enabled").unwrap_or(false),
        has_prefs: dict_bool(map, "hasPrefs").unwrap_or(false),
        has_update: dict_bool(map, "hasUpdate").unwrap_or(false),
        version: dict_f64(map, "version"),
        error,
        url: dict_string(map, "url").filter(|s| !s.is_empty()),
    }
}

const fn decode_extension_state(code: i32) -> &'static str {
    match code {
        1 => "ACTIVE",
        2 => "INACTIVE",
        3 => "ERROR",
        4 => "OUT_OF_DATE",
        5 => "DOWNLOADING",
        6 => "INITIALIZED",
        7 => "DEACTIVATING",
        8 => "ACTIVATING",
        99 => "UNINSTALLED",
        _ => "UNKNOWN",
    }
}

#[derive(Debug, Default)]
pub struct ShellExtDomain;

impl DomainModule for ShellExtDomain {
    fn id(&self) -> &'static str {
        "shell_ext"
    }

    fn description(&self) -> &'static str {
        "GNOME Shell Extensions listing, error inspection, enable/disable, and preferences"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((extension_list_tool_attr(), extension_list))
            .with_route((extension_inspect_tool_attr(), extension_inspect))
            .with_route((extension_set_enabled_tool_attr(), extension_set_enabled))
            .with_route((extension_open_prefs_tool_attr(), extension_open_prefs))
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
            let ok = state
                .dbus
                .bus_is_available(&conn, "org.gnome.Shell.Extensions")
                .await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if ok {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Unavailable
                },
                detail: if ok {
                    String::from("org.gnome.Shell.Extensions service available")
                } else {
                    String::from("org.gnome.Shell.Extensions not available")
                },
                remediation: (!ok)
                    .then(|| String::from("Install gnome-extensions-app / run under GNOME Shell")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_extension_state() {
        assert_eq!(decode_extension_state(1), "ACTIVE");
        assert_eq!(decode_extension_state(3), "ERROR");
        assert_eq!(decode_extension_state(4), "OUT_OF_DATE");
    }
}
