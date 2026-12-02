//! Domain module trait, health diagnostics, and `AppState` tool extractor.

use crate::dbus::DbusHub;
use crate::error::GnomeMcpResult;
use crate::policy::PolicyGuard;
use crate::server::GnomeMcpServer;
use arc_swap::ArcSwap;
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use rmcp::ErrorData;
use rmcp::handler::server::common::FromContextPart;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{ReadResourceResult, Resource};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Readiness classification reported by `gnome-mcp-server +doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Ready,
    Degraded,
    Unavailable,
    Disabled,
}

impl HealthStatus {
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::Degraded => "DEGRADED",
            Self::Unavailable => "UNAVAILABLE",
            Self::Disabled => "DISABLED",
        }
    }
}

/// Structured diagnostic snapshot for a single GNOME domain crate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainHealth {
    pub domain_id: &'static str,
    pub description: &'static str,
    pub status: HealthStatus,
    pub detail: String,
    pub remediation: Option<String>,
}

/// Shared runtime state accessible to all domain tools via the [`AppState`] extractor.
pub struct SharedState {
    pub config_dir: PathBuf,
    pub dbus: DbusHub,
    pub policy: ArcSwap<PolicyGuard>,
    /// Active `SessionManager` inhibit cookies (`cookie -> reason`) automatically uninhibited on drop.
    pub inhibit_cookies: Mutex<HashMap<u32, String>>,
}

impl std::fmt::Debug for SharedState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedState")
            .field("config_dir", &self.config_dir)
            .finish_non_exhaustive()
    }
}

impl SharedState {
    #[must_use]
    pub fn new(config_dir: PathBuf, policy: PolicyGuard) -> Self {
        Self {
            config_dir,
            dbus: DbusHub::new(),
            policy: ArcSwap::from_pointee(policy),
            inhibit_cookies: Mutex::new(HashMap::new()),
        }
    }

    /// Loads an atomic snapshot of the current `PolicyGuard`.
    #[must_use]
    pub fn policy(&self) -> Arc<PolicyGuard> {
        self.policy.load_full()
    }
}

/// Zero-boilerplate `rmcp` tool extractor giving any domain crate's `#[rmcp::tool]`
/// function direct access to `Arc<SharedState>`.
#[derive(Clone, Debug)]
pub struct AppState(pub Arc<SharedState>);

impl FromContextPart<ToolCallContext<'_, GnomeMcpServer>> for AppState {
    fn from_context_part(
        context: &mut ToolCallContext<'_, GnomeMcpServer>,
    ) -> Result<Self, ErrorData> {
        Ok(Self(Arc::clone(context.service.state())))
    }
}

/// Trait implemented by each domain crate (`windows`, `display`, `capture`, `settings`, etc.).
pub trait DomainModule: Send + Sync + 'static {
    /// Short `snake_case` domain identifier matching `[domains]` keys in `config.toml`.
    fn id(&self) -> &'static str;

    /// Concise human-readable description shown in `+doctor` and `+tools`.
    fn description(&self) -> &'static str;

    /// Builds the domain's `ToolRouter<GnomeMcpServer>`.
    fn build_router(&self) -> ToolRouter<GnomeMcpServer>;

    /// Lists optional MCP `Resource` descriptors exposed by this domain.
    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        Vec::new()
    }

    /// Reads a domain-owned `gnome://...` resource URI if handled by this module.
    fn read_resource<'a>(
        &'a self,
        _uri: &'a str,
        _state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        None
    }

    /// Probes live desktop readiness for `gnome-mcp-server +doctor`.
    fn check_health<'a>(&'a self, state: &'a Arc<SharedState>) -> BoxFuture<'a, DomainHealth>;
}
