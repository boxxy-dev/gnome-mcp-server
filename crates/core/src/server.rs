//! Lock-free `GnomeMcpServer` implementing `rmcp::ServerHandler`.

use crate::config::ServerConfig;
use crate::domain::{AppState, DomainHealth, DomainModule, SharedState};
use crate::error::GnomeMcpResult;
use crate::policy::PolicyGuard;
use crate::prompts::{builtin_prompts, resolve_prompt};
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Json;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorData, GetPromptRequestParams, GetPromptResponse,
    Implementation, InitializeRequestParams, InitializeResult, ListPromptsResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResultType, ServerCapabilities, ServerConfig as McpServerConfig, Tool,
};
use rmcp::service::{Peer, RequestContext};
use rmcp::{RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub const SYSTEM_OVERVIEW_URI: &str = "gnome://system/overview";

/// Snapshot returned by the built-in `system_overview` tool and `gnome://system/overview` resource.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemOverview {
    pub server_version: String,
    pub desktop: String,
    pub session_type: String,
    pub gnome_shell_version: Option<String>,
    pub shell_bridge_active: bool,
    pub shell_bridge_bus_name: String,
    pub flatpak_sandbox: bool,
    pub read_only_mode: bool,
    pub config_dir: String,
    pub enabled_domains: Vec<String>,
}

/// Core built-in tool always present so clients can verify connectivity and capability state.
#[rmcp::tool(
    name = "system_overview",
    description = "Inspect GNOME desktop session type, GNOME Shell version, Shell Bridge extension status, read-only policy, and active domain modules.",
    annotations(
        title = "GNOME System Overview",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn system_overview(AppState(state): AppState) -> GnomeMcpResult<Json<SystemOverview>> {
    Ok(Json(collect_system_overview(&state).await))
}

async fn collect_system_overview(state: &SharedState) -> SystemOverview {
    let policy = state.policy();
    let shell_version = state.dbus.gnome_shell_version().await;
    let bridge_active = state.dbus.is_shell_bridge_active().await;

    let domain_ids = [
        "windows",
        "display",
        "capture",
        "settings",
        "apps",
        "shell_ext",
        "audio_media",
        "connectivity",
        "notifications",
        "pim",
        "search",
        "clipboard_keyring",
        "a11y",
    ];
    let enabled_domains = domain_ids
        .into_iter()
        .filter(|id| policy.is_domain_enabled(id))
        .map(ToOwned::to_owned)
        .collect();

    SystemOverview {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        desktop: gnome_mcp_sys_utils::current_desktop(),
        session_type: gnome_mcp_sys_utils::session_type().as_str().to_string(),
        gnome_shell_version: shell_version,
        shell_bridge_active: bridge_active,
        shell_bridge_bus_name: gnome_mcp_sys_utils::shell_bridge_bus_name(),
        flatpak_sandbox: gnome_mcp_sys_utils::is_flatpak(),
        read_only_mode: policy.is_read_only(),
        config_dir: state.config_dir.display().to_string(),
        enabled_domains,
    }
}

/// Primary MCP Server instance shared across transports, CLI `+tools`/`+call`, and hot-reloaders.
#[derive(Clone)]
pub struct GnomeMcpServer {
    state: Arc<SharedState>,
    modules: Arc<Vec<Box<dyn DomainModule>>>,
    router: Arc<ArcSwap<ToolRouter<Self>>>,
    peers: Arc<Mutex<Vec<Peer<RoleServer>>>>,
}

impl std::fmt::Debug for GnomeMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GnomeMcpServer")
            .field("state", &self.state)
            .field("modules_count", &self.modules.len())
            .finish_non_exhaustive()
    }
}

impl GnomeMcpServer {
    #[must_use]
    pub fn new(
        config_dir: PathBuf,
        config: ServerConfig,
        modules: Vec<Box<dyn DomainModule>>,
    ) -> Self {
        let policy = PolicyGuard::new(config);
        let state = Arc::new(SharedState::new(config_dir, policy.clone()));
        let modules = Arc::new(modules);
        let built_router = Self::compose_router(&modules, &policy);

        Self {
            state,
            modules,
            router: Arc::new(ArcSwap::from_pointee(built_router)),
            peers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn compose_router(modules: &[Box<dyn DomainModule>], policy: &PolicyGuard) -> ToolRouter<Self> {
        let mut router =
            ToolRouter::<Self>::new().with_route((system_overview_tool_attr(), system_overview));
        for module in modules {
            if policy.is_domain_enabled(module.id()) {
                router += module.build_router();
            }
        }
        policy.filter_router(&mut router);
        router
    }

    #[must_use]
    pub const fn state(&self) -> &Arc<SharedState> {
        &self.state
    }

    #[must_use]
    pub fn modules(&self) -> &[Box<dyn DomainModule>] {
        &self.modules
    }

    /// Returns all currently active tools sorted deterministically by name.
    #[must_use]
    pub fn list_enabled_tools(&self) -> Vec<Tool> {
        self.router.load().list_all()
    }

    /// Atomically applies a new `ServerConfig`, rebuilds the filtered `ToolRouter`,
    /// and notifies all live MCP client sessions via `notifications/tools/list_changed`.
    pub async fn apply_config(&self, new_config: ServerConfig) {
        let new_policy = PolicyGuard::new(new_config);
        let new_router = Self::compose_router(&self.modules, &new_policy);
        self.state.policy.store(Arc::new(new_policy));
        self.router.store(Arc::new(new_router));

        let active_peers: Vec<Peer<RoleServer>> = {
            let mut guard = self.peers.lock();
            guard.retain(|p| !p.is_transport_closed());
            guard.clone()
        };
        for peer in active_peers {
            let _ = peer.notify_tool_list_changed().await;
        }
    }

    /// Runs concurrent health checks across all registered domain modules for `+doctor`.
    pub async fn check_all_domains(&self) -> Vec<DomainHealth> {
        let futs = self.modules.iter().map(|m| m.check_health(&self.state));
        futures_util::future::join_all(futs).await
    }

    /// Releases any active `SessionManager` idle-inhibit cookies acquired during this server's run.
    pub async fn release_all_leases(&self) {
        let cookies: Vec<u32> = {
            let mut guard = self.state.inhibit_cookies.lock();
            let keys = guard.keys().copied().collect();
            guard.clear();
            keys
        };
        if cookies.is_empty() {
            return;
        }
        if let Ok(conn) = self.state.dbus.session().await
            && let Ok(proxy) = zbus::Proxy::new(
                &conn,
                "org.gnome.SessionManager",
                "/org/gnome/SessionManager",
                "org.gnome.SessionManager",
            )
            .await
        {
            for cookie in cookies {
                let _ = proxy.call_method("Uninhibit", &(cookie,)).await;
            }
        }
    }
}

#[allow(clippy::unused_async_trait_impl)]
impl ServerHandler for GnomeMcpServer {
    fn get_info(&self) -> McpServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .enable_prompts()
            .build();

        McpServerConfig::new(capabilities)
            .with_server_info(
                Implementation::new("gnome-mcp-server", env!("CARGO_PKG_VERSION"))
                    .with_title("GNOME Desktop MCP Server")
                    .with_description(
                        "Full-spectrum GNOME Desktop Environment operations for AI agents",
                    ),
            )
            .with_instructions(
                "Operate and inspect the GNOME desktop safely. Prefer read-only inspection tools \
                 (`system_overview`, `window_list`, `display_get_topology`, `appearance_get`, `audio_get_state`) \
                 before mutating state.",
            )
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        {
            let mut guard = self.peers.lock();
            guard.retain(|p| !p.is_transport_closed());
            guard.push(context.peer);
        }
        self.negotiate_initialize(&request)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let supports_cache_hints = context
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        let tools = self.router.load().list_all();
        let mut res = ListToolsResult::with_all_items(tools);
        res.result_type = Some(ResultType::COMPLETE);
        if supports_cache_hints {
            res.ttl_ms = Some(0);
        }
        Ok(res)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.router.load().get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if gnome_mcp_sys_utils::env::debug_rpc_enabled() {
            log::info!(target: "mcp-rpc", "tools/call name={}", request.name);
        }
        let router = self.router.load_full();
        let tcc = ToolCallContext::new(self, request, context);
        router.call(tcc).await
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let policy = self.state.policy();
        let mut resources = vec![
            Resource::new(SYSTEM_OVERVIEW_URI, "system_overview")
                .with_title("GNOME System Overview")
                .with_description(
                    "Live snapshot of GNOME Shell version, session protocol, bridge status, and enabled domains.",
                )
                .with_mime_type("application/json"),
        ];
        for module in self.modules.iter() {
            if policy.is_domain_enabled(module.id()) {
                resources.extend(module.list_resources(&policy));
            }
        }
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri.as_str();
        if uri == SYSTEM_OVERVIEW_URI {
            let snapshot = collect_system_overview(&self.state).await;
            let body = serde_json::to_string_pretty(&snapshot)
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            let content = ResourceContents::text(body, SYSTEM_OVERVIEW_URI)
                .with_mime_type("application/json");
            return Ok(ReadResourceResult::new(vec![content]).into());
        }

        let policy = self.state.policy();
        for module in self.modules.iter() {
            if policy.is_domain_enabled(module.id())
                && let Some(fut) = module.read_resource(uri, &self.state)
            {
                let res = fut.await.map_err(ErrorData::from)?;
                return Ok(res.into());
            }
        }

        Err(ErrorData::resource_not_found(
            format!("unknown GNOME resource URI: {uri}"),
            None,
        ))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(builtin_prompts()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        resolve_prompt(&request).map(Into::into)
    }
}
