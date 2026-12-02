//! Policy guard governing tool exposure, read-only filtering, and security boundaries.

use crate::config::ServerConfig;
use crate::error::{GnomeMcpError, GnomeMcpResult};
use rmcp::handler::server::router::tool::ToolRouter;
use std::collections::HashSet;

pub const KEYRING_MANAGED_BY_ATTR: &str = "managed_by";
pub const KEYRING_MANAGED_BY_VALUE: &str = "gnome-mcp-server";

/// Immutable, snapshot-safe policy evaluator derived from `ServerConfig` and env overrides.
#[derive(Debug, Clone)]
pub struct PolicyGuard {
    config: ServerConfig,
    effective_read_only: bool,
    disabled_tools: HashSet<String>,
    gsettings_denylist: HashSet<String>,
}

impl PolicyGuard {
    #[must_use]
    pub fn new(config: ServerConfig) -> Self {
        let effective_read_only =
            config.general.read_only || gnome_mcp_sys_utils::env::read_only_override();
        let disabled_tools = config
            .security
            .disabled_tools
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let gsettings_denylist = config
            .security
            .gsettings_denylist
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        Self {
            config,
            effective_read_only,
            disabled_tools,
            gsettings_denylist,
        }
    }

    #[must_use]
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.effective_read_only
    }

    #[must_use]
    pub fn is_domain_enabled(&self, domain_id: &str) -> bool {
        self.config.domains.is_enabled(domain_id)
    }

    /// Prunes disallowed tools from a composed `ToolRouter` based on active policy.
    pub fn filter_router<S: Send + Sync + 'static>(&self, router: &mut ToolRouter<S>) {
        let all_tools = router.list_all();
        for tool in all_tools {
            let name = tool.name.as_ref();
            let is_read_only_tool = tool
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false);

            let should_disable = self.disabled_tools.contains(name)
                || (self.effective_read_only && !is_read_only_tool)
                || (name == "session_power_action"
                    && !self.config.security.allow_session_power_actions)
                || (name == "input_remote_desktop_action"
                    && !self.config.security.allow_remote_desktop_input);

            if should_disable {
                router.disable_route(tool.name.clone());
            }
        }
    }

    /// Ensures the caller is allowed to mutate state (defensive runtime check).
    ///
    /// # Errors
    /// Returns `GnomeMcpError::PolicyDenied` if global read-only mode is active.
    pub fn require_mutation_allowed(&self, action: &str) -> GnomeMcpResult<()> {
        if self.effective_read_only {
            return Err(GnomeMcpError::PolicyDenied(format!(
                "cannot execute '{action}' while server is in read-only mode"
            )));
        }
        Ok(())
    }

    /// Checks whether a `GSettings` schema is allowed to be mutated.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::PolicyDenied` if the schema is in `gsettings_denylist`.
    pub fn check_gsettings_write(&self, schema_id: &str) -> GnomeMcpResult<()> {
        self.require_mutation_allowed("gsettings write")?;
        let normalized = schema_id.trim().to_ascii_lowercase();
        if self.gsettings_denylist.contains(&normalized) {
            return Err(GnomeMcpError::PolicyDenied(format!(
                "GSettings schema '{schema_id}' is protected by security.gsettings_denylist"
            )));
        }
        Ok(())
    }

    /// Checks whether session power actions (logout/suspend/reboot/poweroff) are enabled.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::PolicyDenied` unless `security.allow_session_power_actions = true`.
    pub fn check_power_action(&self) -> GnomeMcpResult<()> {
        self.require_mutation_allowed("session_power_action")?;
        if !self.config.security.allow_session_power_actions {
            return Err(GnomeMcpError::PolicyDenied(String::from(
                "session power actions are disabled; set `security.allow_session_power_actions = true` in config.toml to enable",
            )));
        }
        Ok(())
    }

    /// Checks whether Wayland `RemoteDesktop` input synthesis is enabled in config.
    ///
    /// # Errors
    /// Returns `GnomeMcpError::PolicyDenied` unless `security.allow_remote_desktop_input = true`.
    pub fn check_remote_desktop_input(&self) -> GnomeMcpResult<()> {
        self.require_mutation_allowed("input_remote_desktop_action")?;
        if !self.config.security.allow_remote_desktop_input {
            return Err(GnomeMcpError::PolicyDenied(String::from(
                "RemoteDesktop input synthesis is disabled; set `security.allow_remote_desktop_input = true` in config.toml to enable",
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gsettings_denylist_blocks_lockdown() {
        let guard = PolicyGuard::new(ServerConfig::default());
        assert!(
            guard
                .check_gsettings_write("org.gnome.desktop.lockdown")
                .is_err()
        );
        assert!(
            guard
                .check_gsettings_write("org.gnome.desktop.interface")
                .is_ok()
        );
    }

    #[test]
    fn test_read_only_blocks_mutations() {
        let mut cfg = ServerConfig::default();
        cfg.general.read_only = true;
        let guard = PolicyGuard::new(cfg);
        assert!(guard.is_read_only());
        assert!(guard.require_mutation_allowed("window_close").is_err());
    }
}
