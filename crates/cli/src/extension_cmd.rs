//! Companion `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension installer & lifecycle manager.

use gnome_mcp_core::DbusHub;
use std::path::{Path, PathBuf};
use std::process::Stdio;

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

/// Writes the bundled `gnome-mcp-bridge@boxxy.dev` files into `target_dir`.
///
/// # Errors
/// Returns an error string if directory creation or file writes fail.
pub fn write_bundled_extension_to(target_dir: &Path) -> Result<(), String> {
    let lib_dir = target_dir.join("lib");
    std::fs::create_dir_all(&lib_dir)
        .map_err(|e| format!("failed to create {}: {e}", lib_dir.display()))?;

    let files = [
        (target_dir.join("metadata.json"), METADATA_JSON),
        (target_dir.join("extension.js"), EXTENSION_JS),
        (lib_dir.join("dbusXml.js"), DBUS_XML_JS),
        (lib_dir.join("bridgeService.js"), BRIDGE_SERVICE_JS),
    ];
    for (path, content) in files {
        std::fs::write(&path, content)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(())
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
            write_bundled_extension_to(&dir)?;
            println!("Installed {BRIDGE_EXTENSION_UUID} to {}", dir.display());
            println!("Run `gnome-mcp-server +extension enable` to activate it.");
            Ok(())
        }
        ExtensionSubcommand::Enable | ExtensionSubcommand::Disable => {
            let enable = sub == ExtensionSubcommand::Enable;
            if enable && !dir.join("metadata.json").exists() {
                write_bundled_extension_to(&dir)?;
                println!(
                    "Auto-installed {BRIDGE_EXTENSION_UUID} to {}",
                    dir.display()
                );
            }

            let method = if enable {
                "EnableExtension"
            } else {
                "DisableExtension"
            };
            if let Ok(conn) = hub.session().await
                && let Ok(proxy) = zbus::Proxy::new(
                    &conn,
                    "org.gnome.Shell.Extensions",
                    "/org/gnome/Shell/Extensions",
                    "org.gnome.Shell.Extensions",
                )
                .await
                && let Ok(reply) = proxy.call_method(method, &(BRIDGE_EXTENSION_UUID,)).await
                && let Ok(ok) = reply.body().deserialize::<bool>()
                && ok
            {
                println!(
                    "{} {BRIDGE_EXTENSION_UUID} via org.gnome.Shell.Extensions.",
                    if enable { "Enabled" } else { "Disabled" }
                );
                return Ok(());
            }

            let cli_verb = if enable { "enable" } else { "disable" };
            let status = tokio::process::Command::new("gnome-extensions")
                .args([cli_verb, BRIDGE_EXTENSION_UUID])
                .stdin(Stdio::null())
                .status()
                .await
                .map_err(|e| format!("failed to invoke `gnome-extensions {cli_verb}`: {e}"))?;
            if status.success() {
                println!("`gnome-extensions {cli_verb} {BRIDGE_EXTENSION_UUID}` succeeded.");
                if enable && !hub.is_shell_bridge_active().await {
                    println!(
                        "Note: On GNOME Wayland, newly installed extensions become active on next login."
                    );
                }
                Ok(())
            } else {
                Err(format!(
                    "`gnome-extensions {cli_verb} {BRIDGE_EXTENSION_UUID}` exited with {status} (on Wayland, log out/in once after first install so GNOME Shell indexes the extension)"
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
    fn test_write_bundled_extension_to_tempdir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ext_dir = tmp.path().join(BRIDGE_EXTENSION_UUID);
        write_bundled_extension_to(&ext_dir).expect("install bundled extension");
        assert!(ext_dir.join("metadata.json").exists());
        assert!(ext_dir.join("extension.js").exists());
        assert!(ext_dir.join("lib/dbusXml.js").exists());
        assert!(ext_dir.join("lib/bridgeService.js").exists());
    }
}
