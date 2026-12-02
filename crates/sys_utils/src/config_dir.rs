//! Infallible configuration directory resolution for Stable, Dev, and Ephemeral modes.
//!
//! Strictly performs zero filesystem I/O (`Path::is_absolute` only, never `canonicalize`)
//! and never caches, allowing tests and CLI overrides to switch roots deterministically.

use std::path::PathBuf;

/// Returns a per-UID fallback root inside `std::env::temp_dir()` so headless
/// environments without `$HOME` or `$XDG_RUNTIME_DIR` never collide in `/tmp`.
pub(crate) fn user_scoped_temp_root() -> PathBuf {
    #[cfg(unix)]
    {
        let uid = rustix::process::geteuid().as_raw();
        std::env::temp_dir().join(format!("gnome-mcp-{uid}"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("gnome-mcp")
    }
}

/// Resolves the canonical Stable config directory (ignoring `GNOME_MCP_CONFIG_DIR` and dev flags).
///
/// Follows the XDG Base Directory Specification (`$XDG_CONFIG_HOME/gnome-mcp-server` when absolute,
/// else `$HOME/.config/gnome-mcp-server`).
#[must_use]
pub fn get_stable_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return xdg.join("gnome-mcp-server");
    }
    if let Some(home) =
        std::env::home_dir().filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
    {
        return home.join(".config").join("gnome-mcp-server");
    }
    user_scoped_temp_root().join("gnome-mcp-server")
}

pub(crate) fn resolve_ephemeral_config_dir(slug: &str) -> PathBuf {
    let runtime_root = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(user_scoped_temp_root);
    runtime_root.join(format!("gnome-mcp-server-ephemeral-{slug}"))
}

pub(crate) fn resolve_dev_config_dir(slug: &str) -> PathBuf {
    let dir_name = format!("gnome-mcp-server-{slug}");
    let stable = get_stable_config_dir();
    stable.parent().map_or_else(
        || user_scoped_temp_root().join(&dir_name),
        |p| p.join(&dir_name),
    )
}

pub(crate) fn explicit_config_dir_override(warn_on_relative: bool) -> Option<PathBuf> {
    if let Some(cli_dir) = crate::dev_mode::cli_config_dir()
        && !cli_dir.as_os_str().is_empty()
    {
        if cli_dir.is_absolute() {
            return Some(cli_dir);
        }
        if warn_on_relative {
            log::warn!(
                "--config-dir is not an absolute path: '{}'. Ignoring and falling back.",
                cli_dir.display()
            );
        }
    }

    if let Ok(val) = std::env::var("GNOME_MCP_CONFIG_DIR") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_absolute() {
                return Some(path);
            }
            if warn_on_relative {
                log::warn!(
                    "GNOME_MCP_CONFIG_DIR is not an absolute path: '{trimmed}'. Ignoring and falling back."
                );
            }
        }
    }

    None
}

/// Returns the active configuration root for `gnome-mcp-server`.
#[must_use]
pub fn get_config_dir() -> PathBuf {
    if let Some(override_dir) = explicit_config_dir_override(true) {
        return override_dir;
    }

    let (slug, ephemeral) = crate::dev_mode::resolve_instance_and_ephemeral();
    if ephemeral {
        let effective_slug = slug.as_deref().unwrap_or("dev");
        return resolve_ephemeral_config_dir(effective_slug);
    }

    if let Some(slug) = slug {
        return resolve_dev_config_dir(&slug);
    }

    get_stable_config_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::EnvStateGuard;
    use crate::{CliDevOverrides, configure_dev_options};
    use serial_test::serial;

    #[test]
    #[serial(config_dir)]
    fn test_default_contains_project_name() {
        let _guard = EnvStateGuard::new(None);
        assert!(
            get_config_dir()
                .to_string_lossy()
                .contains("gnome-mcp-server")
        );
    }

    #[test]
    #[serial(config_dir)]
    fn test_cli_precedence_and_relative_fallback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env_dir = tmp.path().join("env-cfg");
        let cli_dir = tmp.path().join("cli-cfg");
        let _guard = EnvStateGuard::new(Some(&env_dir.to_string_lossy()));

        configure_dev_options(CliDevOverrides {
            config_dir: Some(cli_dir.clone()),
            ..Default::default()
        });
        assert_eq!(get_config_dir(), cli_dir);

        configure_dev_options(CliDevOverrides {
            config_dir: Some(PathBuf::from("relative/path")),
            ..Default::default()
        });
        assert_eq!(get_config_dir(), env_dir);
    }

    #[test]
    #[serial(config_dir)]
    fn test_dev_and_ephemeral_resolution() {
        let _guard = EnvStateGuard::new(None);
        configure_dev_options(CliDevOverrides {
            dev: true,
            ..Default::default()
        });
        assert!(
            get_config_dir()
                .to_string_lossy()
                .ends_with("gnome-mcp-server-dev")
        );

        configure_dev_options(CliDevOverrides {
            ephemeral: true,
            instance: Some("ci-1".to_string()),
            ..Default::default()
        });
        assert!(
            get_config_dir()
                .to_string_lossy()
                .ends_with("gnome-mcp-server-ephemeral-ci_1")
        );
    }

    #[test]
    #[serial(config_dir)]
    fn test_xdg_config_home_honors_absolute_and_ignores_relative() {
        let _guard = EnvStateGuard::new(None);
        let tmp = tempfile::tempdir().expect("tempdir");
        let xdg_abs = tmp.path().join("xdg-cfg");

        // SAFETY: serialized via `#[serial(config_dir)]`.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", &xdg_abs);
        }
        assert_eq!(get_stable_config_dir(), xdg_abs.join("gnome-mcp-server"));

        // Per XDG Base Directory spec, relative paths in `XDG_CONFIG_HOME` must be ignored.
        // SAFETY: serialized via `#[serial(config_dir)]`.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", "relative-xdg-dir");
        }
        assert!(get_stable_config_dir().is_absolute());
        assert!(!get_stable_config_dir().starts_with("relative-xdg-dir"));
    }
}
