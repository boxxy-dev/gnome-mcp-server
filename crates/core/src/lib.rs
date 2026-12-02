//! Core engine, configuration, policy, D-Bus hub, and MCP server handler.

pub mod config;
pub mod config_watcher;
pub mod dbus;
pub mod domain;
pub mod error;
pub mod policy;
pub mod prompts;
pub mod server;

pub use config::{
    CaptureConfig, DomainsConfig, GeneralConfig, KeyringSecurityConfig, MailAccountConfig,
    MailTlsMode, PimConfig, SecurityConfig, ServerConfig,
};
pub use config_watcher::spawn_config_watcher;
pub use dbus::{DEFAULT_DBUS_TIMEOUT, DbusHub, INTERACTIVE_PORTAL_TIMEOUT};
pub use domain::{AppState, DomainHealth, DomainModule, HealthStatus, SharedState};
pub use error::{GnomeMcpError, GnomeMcpResult};
pub use policy::PolicyGuard;
pub use server::GnomeMcpServer;
