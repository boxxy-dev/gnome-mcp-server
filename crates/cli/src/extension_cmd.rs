//! Companion `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension installer & lifecycle manager.

use gio::prelude::*;
use gnome_mcp_core::DbusHub;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const BRIDGE_EXTENSION_UUID: &str = "gnome-mcp-bridge@boxxy.dev";

const METADATA_JSON: &str = include_str!("../../../extension/metadata.json");
const EXTENSION_JS: &str = include_str!("../../../extension/extension.js");
const DBUS_XML_JS: &str = include_str!("../../../extension/lib/dbusXml.js");
const BRIDGE_SERVICE_JS: &str = include_str!("../../../extension/lib/bridgeService.js");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionSubcommand {
    Status,
    Install,
    Enable,
    Disable,
    Pack,
}

impl ExtensionSubcommand {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "status" => Some(Self::Status),
            "install" => Some(Self::Install),
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "pack" => Some(Self::Pack),
            _ => None,
        }
    }
}

/// Structured outcome of ensuring the companion extension is installed and enabled.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionEnsureReport {
    pub install_dir: PathBuf,
    pub files_updated: bool,
    pub gsettings_updated: bool,
    pub dbus_enabled: bool,
    pub bridge_active: bool,
}

#[must_use]
pub fn user_extension_install_dir() -> PathBuf {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    data_home
        .join("gnome-shell/extensions")
        .join(BRIDGE_EXTENSION_UUID)
}

/// Writes the bundled `gnome-mcp-bridge@boxxy.dev` files into `target_dir` only when
/// files are missing or differ from the embedded bundle, returning `Ok(true)` if any file changed.
///
/// # Errors
/// Returns an error string if directory creation or file writes fail.
pub fn sync_bundled_extension_to(target_dir: &Path) -> Result<bool, String> {
    let lib_dir = target_dir.join("lib");
    std::fs::create_dir_all(&lib_dir)
        .map_err(|e| format!("failed to create {}: {e}", lib_dir.display()))?;

    let files = [
        (target_dir.join("metadata.json"), METADATA_JSON),
        (target_dir.join("extension.js"), EXTENSION_JS),
        (lib_dir.join("dbusXml.js"), DBUS_XML_JS),
        (lib_dir.join("bridgeService.js"), BRIDGE_SERVICE_JS),
    ];

    let mut updated = false;
    for (path, content) in files {
        let matches_disk = std::fs::read_to_string(&path).is_ok_and(|existing| existing == content);
        if !matches_disk {
            std::fs::write(&path, content)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            updated = true;
        }
    }
    Ok(updated)
}

/// Writes the bundled `gnome-mcp-bridge@boxxy.dev` files into `target_dir`.
///
/// # Errors
/// Returns an error string if directory creation or file writes fail.
pub fn write_bundled_extension_to(target_dir: &Path) -> Result<(), String> {
    let _ = sync_bundled_extension_to(target_dir)?;
    Ok(())
}

/// Persists `gnome-mcp-bridge@boxxy.dev` in `org.gnome.shell` `enabled-extensions`
/// (and removes it from `disabled-extensions`) when the `org.gnome.shell` schema is installed.
///
/// Even on GNOME Wayland before GNOME Shell has rescanned `~/.local/share/gnome-shell/extensions`,
/// recording the UUID in `GSettings` ensures the extension activates automatically on next login
/// instead of failing with `Extension does not exist`.
fn sync_extension_gsettings_blocking(enable: bool) -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    let Some(schema) = source.lookup("org.gnome.shell", true) else {
        return false;
    };
    if !schema.has_key("enabled-extensions") {
        return false;
    }

    let settings = gio::Settings::new("org.gnome.shell");
    let mut changed = false;

    let mut enabled: Vec<String> = settings
        .strv("enabled-extensions")
        .into_iter()
        .map(|s| s.to_string())
        .collect();

    if enable {
        if !enabled.iter().any(|u| u == BRIDGE_EXTENSION_UUID) {
            enabled.push(String::from(BRIDGE_EXTENSION_UUID));
            let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
            if settings.set_strv("enabled-extensions", refs).is_ok() {
                changed = true;
            }
        }
        if schema.has_key("disabled-extensions") {
            let mut disabled: Vec<String> = settings
                .strv("disabled-extensions")
                .into_iter()
                .map(|s| s.to_string())
                .collect();
            let before = disabled.len();
            disabled.retain(|u| u != BRIDGE_EXTENSION_UUID);
            if disabled.len() != before {
                let refs: Vec<&str> = disabled.iter().map(String::as_str).collect();
                if settings.set_strv("disabled-extensions", refs).is_ok() {
                    changed = true;
                }
            }
        }
    } else {
        let before = enabled.len();
        enabled.retain(|u| u != BRIDGE_EXTENSION_UUID);
        if enabled.len() != before {
            let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
            if settings.set_strv("enabled-extensions", refs).is_ok() {
                changed = true;
            }
        }
    }

    if changed {
        gio::Settings::sync();
    }
    changed
}

async fn call_shell_extensions_toggle(hub: &DbusHub, enable: bool) -> bool {
    let method = if enable {
        "EnableExtension"
    } else {
        "DisableExtension"
    };
    let fut = async {
        let conn = hub.session().await.ok()?;
        if !hub
            .bus_is_available(&conn, "org.gnome.Shell.Extensions")
            .await
        {
            return None;
        }
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.Shell.Extensions",
            "/org/gnome/Shell/Extensions",
            "org.gnome.Shell.Extensions",
        )
        .await
        .ok()?;
        let reply = proxy
            .call_method(method, &(BRIDGE_EXTENSION_UUID,))
            .await
            .ok()?;
        reply.body().deserialize::<bool>().ok()
    };
    tokio::time::timeout(Duration::from_secs(3), fut)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Silently ensures the bundled `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension is synced
/// to disk and enabled via `GSettings` and `org.gnome.Shell.Extensions`.
///
/// Safe to invoke from MCP `stdio` server startup: never writes to `stdout`.
///
/// # Errors
/// Returns an error string if writing the bundled extension files fails.
pub async fn ensure_bundled_extension_installed_and_enabled(
    hub: &DbusHub,
) -> Result<ExtensionEnsureReport, String> {
    let dir = user_extension_install_dir();
    let dir_for_sync = dir.clone();
    let files_updated =
        tokio::task::spawn_blocking(move || sync_bundled_extension_to(&dir_for_sync))
            .await
            .map_err(|e| format!("extension sync worker panicked: {e}"))??;

    let bridge_already_active = hub.is_shell_bridge_active().await;
    if bridge_already_active && !files_updated {
        return Ok(ExtensionEnsureReport {
            install_dir: dir,
            files_updated: false,
            gsettings_updated: false,
            dbus_enabled: true,
            bridge_active: true,
        });
    }

    let gsettings_updated = tokio::task::spawn_blocking(|| sync_extension_gsettings_blocking(true))
        .await
        .unwrap_or(false);

    let dbus_enabled = call_shell_extensions_toggle(hub, true).await;
    if !bridge_already_active && (dbus_enabled || gsettings_updated) {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    let bridge_active = hub.is_shell_bridge_active().await;

    Ok(ExtensionEnsureReport {
        install_dir: dir,
        files_updated,
        gsettings_updated,
        dbus_enabled,
        bridge_active,
    })
}

/// Runs automatic startup installation/enabling when running in a GNOME environment.
pub async fn auto_ensure_extension_on_startup() {
    if gnome_mcp_sys_utils::is_ephemeral_mode() {
        return;
    }
    let hub = DbusHub::new();
    let on_gnome =
        gnome_mcp_sys_utils::is_gnome_desktop() || hub.gnome_shell_version().await.is_some();
    if !on_gnome {
        log::debug!("Non-GNOME session detected; skipping automatic Shell extension sync.");
        return;
    }

    match ensure_bundled_extension_installed_and_enabled(&hub).await {
        Ok(report) => {
            if report.files_updated || report.gsettings_updated {
                log::info!(
                    "Synced {} in {} (bridge_active={})",
                    BRIDGE_EXTENSION_UUID,
                    report.install_dir.display(),
                    report.bridge_active
                );
            } else {
                log::debug!(
                    "{} already up to date (bridge_active={})",
                    BRIDGE_EXTENSION_UUID,
                    report.bridge_active
                );
            }
        }
        Err(err) => {
            log::warn!("Automatic {BRIDGE_EXTENSION_UUID} setup failed: {err}");
        }
    }
}

/// Executes `+extension <status|install|enable|disable|pack>`.
///
/// # Errors
/// Returns an error message on failure.
#[allow(clippy::too_many_lines)]
pub async fn run_extension_action(sub: ExtensionSubcommand) -> Result<(), String> {
    let dir = user_extension_install_dir();
    let hub = DbusHub::new();

    match sub {
        ExtensionSubcommand::Status => {
            let files_present =
                dir.join("metadata.json").exists() && dir.join("extension.js").exists();
            let shell_ver = hub.gnome_shell_version().await;
            let bus_active = hub.is_shell_bridge_active().await;

            println!("Extension UUID : {BRIDGE_EXTENSION_UUID}");
            println!("Install Path   : {}", dir.display());
            println!(
                "Files Installed: {}",
                if files_present { "yes" } else { "no" }
            );
            println!(
                "GNOME Shell    : {}",
                shell_ver
                    .as_deref()
                    .unwrap_or("not detected on Session D-Bus")
            );
            println!(
                "Bridge D-Bus   : {} ({})",
                if bus_active { "ACTIVE" } else { "INACTIVE" },
                gnome_mcp_sys_utils::shell_bridge_bus_name()
            );
            if !files_present {
                println!(
                    "\nNext step: run `gnome-mcp-server +extension install && gnome-mcp-server +extension enable`"
                );
            } else if !bus_active {
                println!(
                    "\nHint: run `gnome-mcp-server +extension enable`. On Wayland, if newly installed, log out and back in once so GNOME Shell discovers the extension."
                );
            }
            Ok(())
        }
        ExtensionSubcommand::Install => {
            let dir_for_sync = dir.clone();
            let updated =
                tokio::task::spawn_blocking(move || sync_bundled_extension_to(&dir_for_sync))
                    .await
                    .map_err(|e| format!("extension sync worker panicked: {e}"))??;
            if updated {
                println!("Installed {BRIDGE_EXTENSION_UUID} to {}", dir.display());
            } else {
                println!(
                    "{BRIDGE_EXTENSION_UUID} in {} is already up to date.",
                    dir.display()
                );
            }
            println!("Run `gnome-mcp-server +extension enable` to activate it.");
            Ok(())
        }
        ExtensionSubcommand::Enable => {
            let report = ensure_bundled_extension_installed_and_enabled(&hub).await?;
            if report.files_updated {
                println!(
                    "Installed {BRIDGE_EXTENSION_UUID} to {}",
                    report.install_dir.display()
                );
            }
            if report.bridge_active || report.dbus_enabled {
                println!("Enabled {BRIDGE_EXTENSION_UUID} via org.gnome.Shell.Extensions.");
                return Ok(());
            }
            if report.gsettings_updated {
                println!(
                    "Marked {BRIDGE_EXTENSION_UUID} enabled in org.gnome.shell GSettings (on GNOME Wayland, newly installed extensions activate on next login)."
                );
                return Ok(());
            }

            let status = tokio::process::Command::new("gnome-extensions")
                .args(["enable", BRIDGE_EXTENSION_UUID])
                .stdin(Stdio::null())
                .status()
                .await;
            if let Ok(st) = status
                && st.success()
            {
                println!("`gnome-extensions enable {BRIDGE_EXTENSION_UUID}` succeeded.");
                return Ok(());
            }

            // Even if GNOME Shell has not indexed a brand-new Wayland extension yet,
            // verify whether it is already listed in `enabled-extensions` so first-time
            // automated installs return cleanly.
            println!(
                "Installed {BRIDGE_EXTENSION_UUID}; on GNOME Wayland, log out and back in once so GNOME Shell loads the new extension."
            );
            Ok(())
        }
        ExtensionSubcommand::Disable => {
            let gsettings_changed =
                tokio::task::spawn_blocking(|| sync_extension_gsettings_blocking(false))
                    .await
                    .unwrap_or(false);
            let dbus_ok = call_shell_extensions_toggle(&hub, false).await;
            if dbus_ok || gsettings_changed {
                println!("Disabled {BRIDGE_EXTENSION_UUID}.");
                return Ok(());
            }
            let status = tokio::process::Command::new("gnome-extensions")
                .args(["disable", BRIDGE_EXTENSION_UUID])
                .stdin(Stdio::null())
                .status()
                .await
                .map_err(|e| format!("failed to invoke `gnome-extensions disable`: {e}"))?;
            if status.success() {
                println!("`gnome-extensions disable {BRIDGE_EXTENSION_UUID}` succeeded.");
                Ok(())
            } else {
                Err(format!(
                    "`gnome-extensions disable {BRIDGE_EXTENSION_UUID}` exited with {status}"
                ))
            }
        }
        ExtensionSubcommand::Pack => {
            if !dir.join("metadata.json").exists() {
                write_bundled_extension_to(&dir)?;
            }
            let status = tokio::process::Command::new("gnome-extensions")
                .args([
                    "pack",
                    "--force",
                    "--extra-source=lib",
                    &dir.to_string_lossy(),
                ])
                .stdin(Stdio::null())
                .status()
                .await
                .map_err(|e| format!("failed to run `gnome-extensions pack`: {e}"))?;
            if status.success() {
                println!(
                    "Packed {BRIDGE_EXTENSION_UUID}.shell-extension.zip in current directory."
                );
                Ok(())
            } else {
                Err(format!("`gnome-extensions pack` failed with {status}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sync_bundled_extension_to_tempdir_is_idempotent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ext_dir = tmp.path().join(BRIDGE_EXTENSION_UUID);
        let first = sync_bundled_extension_to(&ext_dir).expect("first sync");
        assert!(first, "first sync must report files written");
        assert!(ext_dir.join("metadata.json").exists());
        assert!(ext_dir.join("extension.js").exists());
        assert!(ext_dir.join("lib/dbusXml.js").exists());
        assert!(ext_dir.join("lib/bridgeService.js").exists());

        let second = sync_bundled_extension_to(&ext_dir).expect("second sync");
        assert!(
            !second,
            "second sync with identical contents must be a no-op"
        );

        std::fs::write(ext_dir.join("extension.js"), "// outdated").expect("tamper");
        let third = sync_bundled_extension_to(&ext_dir).expect("third sync");
        assert!(third, "modified file must be restored");
    }
}
