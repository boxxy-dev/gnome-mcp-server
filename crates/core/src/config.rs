//! Declarative TOML configuration schema and disk loader.

use gnome_mcp_sys_utils::InlineImageFormat;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const CONFIG_FILE_NAME: &str = "config.toml";

/// Top-level configuration loaded from `<config_dir>/config.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerConfig {
    pub general: GeneralConfig,
    pub capture: CaptureConfig,
    pub domains: DomainsConfig,
    pub pim: PimConfig,
    pub security: SecurityConfig,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GeneralConfig {
    /// Strips all mutating and destructive tools from the router when `true`.
    pub read_only: bool,
    /// Automatically installs and enables the bundled `gnome-mcp-bridge@boxxy.dev`
    /// GNOME Shell extension when `gnome-mcp-server` starts on a GNOME session.
    #[serde(default = "default_true")]
    pub auto_install_extension: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            read_only: false,
            auto_install_extension: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CaptureConfig {
    pub max_inline_dimension: u32,
    pub inline_format: InlineImageFormat,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            max_inline_dimension: 1920,
            inline_format: InlineImageFormat::Webp,
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DomainsConfig {
    pub windows: bool,
    pub display: bool,
    pub capture: bool,
    pub settings: bool,
    pub apps: bool,
    pub shell_ext: bool,
    pub audio_media: bool,
    pub connectivity: bool,
    pub notifications: bool,
    pub pim: bool,
    pub search: bool,
    pub clipboard_keyring: bool,
    pub a11y: bool,
}

impl Default for DomainsConfig {
    fn default() -> Self {
        Self {
            windows: true,
            display: true,
            capture: true,
            settings: true,
            apps: true,
            shell_ext: true,
            audio_media: true,
            connectivity: true,
            notifications: true,
            pim: true,
            search: true,
            clipboard_keyring: true,
            a11y: true,
        }
    }
}

impl DomainsConfig {
    #[must_use]
    pub fn is_enabled(&self, domain_id: &str) -> bool {
        match domain_id {
            "windows" => self.windows,
            "display" => self.display,
            "capture" => self.capture,
            "settings" => self.settings,
            "apps" => self.apps,
            "shell_ext" => self.shell_ext,
            "audio_media" => self.audio_media,
            "connectivity" => self.connectivity,
            "notifications" => self.notifications,
            "pim" => self.pim,
            "search" => self.search,
            "clipboard_keyring" => self.clipboard_keyring,
            "a11y" => self.a11y,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MailTlsMode {
    /// Implicit TLS (`IMAPS` port 993 / `SMTPS` port 465).
    #[default]
    Tls,
    /// Explicit `STARTTLS` upgrade (`IMAP` port 143 / `SMTP` submission port 587).
    Starttls,
    /// Unencrypted TCP — permitted strictly on loopback (`127.0.0.1`, `::1`, `localhost`) for local bridges.
    None,
}

impl MailTlsMode {
    /// Returns `true` when `host` is a loopback address safe for local mail bridges (Proton Bridge, `DavMail`).
    #[must_use]
    pub fn is_loopback_host(host: &str) -> bool {
        let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
        trimmed.eq_ignore_ascii_case("localhost") || trimmed == "127.0.0.1" || trimmed == "::1"
    }
}

/// Declarative IMAP/SMTP account entry in `[[pim.mail_accounts]]` for providers not managed by
/// `org.gnome.OnlineAccounts`.
///
/// Passwords are never stored in `config.toml`; they are resolved from GNOME Keyring (`oo7`)
/// under `{"managed_by": "gnome-mcp-server", "service": "gnome-mcp-mail", "account": "<id>"}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MailAccountConfig {
    pub id: String,
    pub email: String,
    pub display_name: Option<String>,
    pub imap_host: String,
    pub imap_port: Option<u16>,
    pub imap_tls: MailTlsMode,
    pub imap_username: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    pub smtp_tls: MailTlsMode,
    pub smtp_username: Option<String>,
}

impl Default for MailAccountConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            email: String::new(),
            display_name: None,
            imap_host: String::new(),
            imap_port: None,
            imap_tls: MailTlsMode::Tls,
            imap_username: None,
            smtp_host: None,
            smtp_port: None,
            smtp_tls: MailTlsMode::Starttls,
            smtp_username: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PimConfig {
    pub calendar_days_ahead: u32,
    pub calendar_days_behind: u32,
    pub tasks_include_completed: bool,
    pub mail_days_back: u32,
    pub mail_max_list_results: usize,
    pub default_calendar_source_uid: Option<String>,
    pub default_task_list_source_uid: Option<String>,
    pub default_address_book_source_uid: Option<String>,
    pub default_mail_account_id: Option<String>,
    pub mail_accounts: Vec<MailAccountConfig>,
}

impl Default for PimConfig {
    fn default() -> Self {
        Self {
            calendar_days_ahead: 30,
            calendar_days_behind: 0,
            tasks_include_completed: false,
            mail_days_back: 7,
            mail_max_list_results: 50,
            default_calendar_source_uid: None,
            default_task_list_source_uid: None,
            default_address_book_source_uid: None,
            default_mail_account_id: None,
            mail_accounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SecurityConfig {
    pub disabled_tools: Vec<String>,
    pub allow_session_power_actions: bool,
    pub allow_remote_desktop_input: bool,
    pub gsettings_denylist: Vec<String>,
    pub keyring: KeyringSecurityConfig,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            disabled_tools: Vec::new(),
            allow_session_power_actions: false,
            allow_remote_desktop_input: false,
            gsettings_denylist: vec![String::from("org.gnome.desktop.lockdown")],
            keyring: KeyringSecurityConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct KeyringSecurityConfig {
    pub strict_namespace: bool,
    pub allow_unscoped_read: bool,
}

impl Default for KeyringSecurityConfig {
    fn default() -> Self {
        Self {
            strict_namespace: true,
            allow_unscoped_read: false,
        }
    }
}

impl ServerConfig {
    /// Returns `<config_dir>/config.toml`.
    #[must_use]
    pub fn config_file_path(config_dir: &Path) -> PathBuf {
        config_dir.join(CONFIG_FILE_NAME)
    }

    /// Loads `<config_dir>/config.toml`, returning `Self::default()` if the file does not exist.
    ///
    /// # Errors
    /// Returns an error if an existing config file cannot be read or contains invalid TOML.
    pub fn load_from_dir(config_dir: &Path) -> Result<Self, String> {
        let path = Self::config_file_path(config_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::parse_toml(&raw).map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    /// Parses a TOML string into a normalized `ServerConfig`.
    ///
    /// # Errors
    /// Returns a TOML deserialization error message on invalid input.
    pub fn parse_toml(raw: &str) -> Result<Self, String> {
        let mut cfg: Self = toml::from_str(raw).map_err(|e| e.to_string())?;
        cfg.capture.max_inline_dimension = cfg.capture.max_inline_dimension.clamp(256, 8192);
        cfg.pim.calendar_days_ahead = cfg.pim.calendar_days_ahead.min(365);
        cfg.pim.calendar_days_behind = cfg.pim.calendar_days_behind.min(365);
        cfg.pim.mail_days_back = cfg.pim.mail_days_back.clamp(1, 365);
        cfg.pim.mail_max_list_results = cfg.pim.mail_max_list_results.clamp(1, 200);
        cfg.pim.default_calendar_source_uid =
            normalize_optional_uid(cfg.pim.default_calendar_source_uid);
        cfg.pim.default_task_list_source_uid =
            normalize_optional_uid(cfg.pim.default_task_list_source_uid);
        cfg.pim.default_address_book_source_uid =
            normalize_optional_uid(cfg.pim.default_address_book_source_uid);
        cfg.pim.default_mail_account_id = normalize_optional_uid(cfg.pim.default_mail_account_id);
        for acct in &mut cfg.pim.mail_accounts {
            acct.id = acct.id.trim().to_owned();
            acct.email = acct.email.trim().to_owned();
            acct.imap_host = acct.imap_host.trim().to_owned();
            acct.display_name = normalize_optional_uid(acct.display_name.take());
            acct.imap_username = normalize_optional_uid(acct.imap_username.take());
            acct.smtp_host = normalize_optional_uid(acct.smtp_host.take());
            acct.smtp_username = normalize_optional_uid(acct.smtp_username.take());
        }
        Ok(cfg)
    }
}

fn normalize_optional_uid(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config_is_safe() {
        let cfg = ServerConfig::default();
        assert!(!cfg.general.read_only);
        assert!(!cfg.security.allow_session_power_actions);
        assert!(!cfg.security.allow_remote_desktop_input);
        assert!(cfg.security.keyring.strict_namespace);
        assert!(!cfg.security.keyring.allow_unscoped_read);
        assert!(
            cfg.security
                .gsettings_denylist
                .contains(&"org.gnome.desktop.lockdown".to_string())
        );
    }

    #[test]
    fn test_parse_partial_toml() {
        let parsed = ServerConfig::parse_toml(
            r#"
            [general]
            read_only = true

            [domains]
            pim = false

            [pim]
            default_calendar_source_uid = "  caldav-primary-1  "
            default_task_list_source_uid = "   "
            "#,
        )
        .expect("valid toml");
        assert!(parsed.general.read_only);
        assert!(!parsed.domains.pim);
        assert!(parsed.domains.windows);
        assert_eq!(
            parsed.pim.default_calendar_source_uid.as_deref(),
            Some("caldav-primary-1")
        );
        assert!(parsed.pim.default_task_list_source_uid.is_none());
    }

    #[test]
    fn test_parse_mail_accounts_and_loopback_check() {
        let parsed = ServerConfig::parse_toml(
            r#"
            [pim]
            mail_days_back = 0
            mail_max_list_results = 999
            default_mail_account_id = "  work-box  "

            [[pim.mail_accounts]]
            id = " work-box "
            email = " alice@example.com "
            display_name = " Alice Example "
            imap_host = " imap.example.com "
            smtp_host = " smtp.example.com "
            "#,
        )
        .expect("valid mail config");

        assert_eq!(parsed.pim.mail_days_back, 1);
        assert_eq!(parsed.pim.mail_max_list_results, 200);
        assert_eq!(
            parsed.pim.default_mail_account_id.as_deref(),
            Some("work-box")
        );
        assert_eq!(parsed.pim.mail_accounts.len(), 1);
        let acct = &parsed.pim.mail_accounts[0];
        assert_eq!(acct.id, "work-box");
        assert_eq!(acct.email, "alice@example.com");
        assert_eq!(acct.display_name.as_deref(), Some("Alice Example"));
        assert_eq!(acct.imap_host, "imap.example.com");
        assert_eq!(acct.imap_tls, MailTlsMode::Tls);
        assert_eq!(acct.smtp_tls, MailTlsMode::Starttls);

        assert!(MailTlsMode::is_loopback_host("127.0.0.1"));
        assert!(MailTlsMode::is_loopback_host("[::1]"));
        assert!(MailTlsMode::is_loopback_host("LOCALHOST"));
        assert!(!MailTlsMode::is_loopback_host("imap.example.com"));
    }
}
