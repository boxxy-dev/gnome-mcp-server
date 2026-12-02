//! GNOME `GSettings`, Appearance, Wallpapers, and Custom Keybindings domain module.

pub mod appearance;
pub mod gsettings;

use futures_util::future::BoxFuture;
use gnome_mcp_core::{
    DomainHealth, DomainModule, GnomeMcpError, GnomeMcpResult, GnomeMcpServer, HealthStatus,
    PolicyGuard, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use std::sync::Arc;

pub const APPEARANCE_RESOURCE_URI: &str = "gnome://settings/appearance";

#[derive(Debug, Default)]
pub struct SettingsDomain;

impl DomainModule for SettingsDomain {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn description(&self) -> &'static str {
        "Schema-validated GSettings, GNOME 47+ appearance/accent colors, wallpapers, and custom shortcuts"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((
                gsettings::gsettings_list_schemas_tool_attr(),
                gsettings::gsettings_list_schemas,
            ))
            .with_route((
                gsettings::gsettings_inspect_schema_tool_attr(),
                gsettings::gsettings_inspect_schema,
            ))
            .with_route((
                gsettings::gsettings_get_tool_attr(),
                gsettings::gsettings_get,
            ))
            .with_route((
                gsettings::gsettings_set_tool_attr(),
                gsettings::gsettings_set,
            ))
            .with_route((
                gsettings::gsettings_reset_tool_attr(),
                gsettings::gsettings_reset,
            ))
            .with_route((
                appearance::appearance_get_tool_attr(),
                appearance::appearance_get,
            ))
            .with_route((
                appearance::appearance_set_tool_attr(),
                appearance::appearance_set,
            ))
            .with_route((
                appearance::keybinding_list_custom_tool_attr(),
                appearance::keybinding_list_custom,
            ))
            .with_route((
                appearance::keybinding_set_custom_tool_attr(),
                appearance::keybinding_set_custom,
            ))
            .with_route((
                appearance::keybinding_remove_custom_tool_attr(),
                appearance::keybinding_remove_custom,
            ))
    }

    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        vec![
            Resource::new(APPEARANCE_RESOURCE_URI, "gnome_appearance")
                .with_title("GNOME Desktop Appearance")
                .with_description(
                    "Current dark/light scheme, accent color, GTK/icon/cursor themes, font scaling, and wallpapers.",
                )
                .with_mime_type("application/json"),
        ]
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        _state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        if uri != APPEARANCE_RESOURCE_URI {
            return None;
        }
        Some(Box::pin(async move {
            let state = tokio::task::spawn_blocking(appearance::read_appearance_sync)
                .await
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
            let body = serde_json::to_string_pretty(&state)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            Ok(ReadResourceResult::new(vec![
                ResourceContents::text(body, APPEARANCE_RESOURCE_URI)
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
            let probe = tokio::task::spawn_blocking(|| {
                gio::SettingsSchemaSource::default()
                    .and_then(|src| src.lookup("org.gnome.desktop.interface", true))
                    .is_some()
            })
            .await
            .unwrap_or(false);

            if probe {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Ready,
                    detail: String::from(
                        "GSettingsSchemaSource & org.gnome.desktop.interface available",
                    ),
                    remediation: None,
                }
            } else {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Unavailable,
                    detail: String::from("org.gnome.desktop.interface GSettings schema missing"),
                    remediation: Some(String::from("Install gsettings-desktop-schemas")),
                }
            }
        })
    }
}
