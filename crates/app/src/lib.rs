//! Server builder composing all 13 GNOME domain modules into `GnomeMcpServer`.

use gnome_mcp_a11y::A11yDomain;
use gnome_mcp_apps::AppsDomain;
use gnome_mcp_audio_media::AudioMediaDomain;
use gnome_mcp_capture::CaptureDomain;
use gnome_mcp_clipboard_keyring::ClipboardKeyringDomain;
use gnome_mcp_connectivity::ConnectivityDomain;
use gnome_mcp_core::{DomainModule, GnomeMcpServer, ServerConfig};
use gnome_mcp_display::DisplayDomain;
use gnome_mcp_notifications::NotificationsDomain;
use gnome_mcp_pim::PimDomain;
use gnome_mcp_search::SearchDomain;
use gnome_mcp_settings::SettingsDomain;
use gnome_mcp_shell_ext::ShellExtDomain;
use gnome_mcp_windows::WindowsDomain;
use std::path::PathBuf;

/// Instantiates all 13 built-in GNOME domain modules.
#[must_use]
pub fn default_domain_modules() -> Vec<Box<dyn DomainModule>> {
    vec![
        Box::new(WindowsDomain),
        Box::new(DisplayDomain),
        Box::new(CaptureDomain),
        Box::new(SettingsDomain),
        Box::new(AppsDomain),
        Box::new(ShellExtDomain),
        Box::new(AudioMediaDomain),
        Box::new(ConnectivityDomain),
        Box::new(NotificationsDomain),
        Box::new(PimDomain),
        Box::new(SearchDomain),
        Box::new(ClipboardKeyringDomain),
        Box::new(A11yDomain),
    ]
}

/// Builds a fully populated `GnomeMcpServer` wired with all 13 GNOME domain crates.
#[must_use]
pub fn build_default_server(config_dir: PathBuf, config: ServerConfig) -> GnomeMcpServer {
    GnomeMcpServer::new(config_dir, config, default_domain_modules())
}
