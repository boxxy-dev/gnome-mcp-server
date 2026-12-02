//! Isolated `--dev`, `--instance`, and `--ephemeral` lifecycle management.

use parking_lot::RwLock;
use rustix::fs::{FlockOperation, flock};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

pub const STABLE_SHELL_BRIDGE_BUS_NAME: &str = "dev.boxxy.GnomeMcp.Bridge1";
pub const DEVEL_SHELL_BRIDGE_BUS_NAME: &str = "dev.boxxy.GnomeMcp.Bridge1.Devel";
pub const SHELL_BRIDGE_OBJECT_PATH: &str = "/dev/boxxy/GnomeMcp/Bridge";

/// Command-line overrides applied once during process startup before workers spawn.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default)]
pub struct CliDevOverrides {
    pub config_dir: Option<PathBuf>,
    pub dev: bool,
    pub ephemeral: bool,
    pub instance: Option<String>,
    pub read_only: bool,
    pub debug_rpc: bool,
}

static CLI_OVERRIDES: RwLock<CliDevOverrides> = RwLock::new(CliDevOverrides {
    config_dir: None,
    dev: false,
    ephemeral: false,
    instance: None,
    read_only: false,
    debug_rpc: false,
});

/// Kept open for process lifetime so concurrent ephemeral runs hold a shared flock.
static EPHEMERAL_LOCK_FILE: RwLock<Option<File>> = RwLock::new(None);

/// Installs CLI overrides globally.
pub fn configure_dev_options(overrides: CliDevOverrides) {
    *CLI_OVERRIDES.write() = overrides;
}

pub(crate) fn cli_config_dir() -> Option<PathBuf> {
    CLI_OVERRIDES.read().config_dir.clone()
}

pub(crate) fn cli_debug_rpc() -> bool {
    CLI_OVERRIDES.read().debug_rpc
}

pub(crate) fn cli_read_only() -> bool {
    CLI_OVERRIDES.read().read_only
}

/// Sanitizes an arbitrary instance name into a D-Bus and filesystem safe `[a-z0-9_]` slug.
#[must_use]
pub fn sanitize_instance_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(32));
    for ch in trimmed.chars() {
        if out.len() >= 32 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == '.') && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let cleaned = out.trim_matches('_').to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

pub(crate) fn resolve_instance_and_ephemeral() -> (Option<String>, bool) {
    let guard = CLI_OVERRIDES.read();
    let ephemeral = guard.ephemeral || crate::env::env_truthy("GNOME_MCP_EPHEMERAL");
    let cli_instance = guard.instance.as_deref().and_then(sanitize_instance_slug);
    let cli_dev = guard.dev;
    drop(guard);

    let env_instance = std::env::var("GNOME_MCP_INSTANCE")
        .ok()
        .and_then(|v| sanitize_instance_slug(&v));
    let dev_flag = cli_dev || crate::env::env_truthy("GNOME_MCP_DEV");

    let slug = cli_instance
        .or(env_instance)
        .or_else(|| (dev_flag || ephemeral).then(|| String::from("dev")));
    (slug, ephemeral)
}

/// Returns the active instance slug (`Some("dev")` or custom slug) when in dev/ephemeral mode.
#[must_use]
pub fn instance_id() -> Option<String> {
    resolve_instance_and_ephemeral().0
}

/// Returns `true` when running in `--dev`, `--instance`, or `--ephemeral` mode.
#[must_use]
pub fn is_dev_instance() -> bool {
    let (slug, ephemeral) = resolve_instance_and_ephemeral();
    slug.is_some() || ephemeral
}

/// Returns `true` when `--ephemeral` or `GNOME_MCP_EPHEMERAL=1` is active.
#[must_use]
pub fn is_ephemeral_mode() -> bool {
    resolve_instance_and_ephemeral().1
}

/// Resolves the D-Bus bus name for the companion GNOME Shell Bridge extension.
#[must_use]
pub fn shell_bridge_bus_name() -> String {
    match instance_id().as_deref() {
        None => String::from(STABLE_SHELL_BRIDGE_BUS_NAME),
        Some("dev") => String::from(DEVEL_SHELL_BRIDGE_BUS_NAME),
        Some(slug) => format!("{DEVEL_SHELL_BRIDGE_BUS_NAME}.i_{slug}"),
    }
}

/// Prepares the active config directory when running in `--dev` or `--ephemeral` mode.
///
/// In `--ephemeral` mode, creates a `0700` owner-verified directory and acquires an `flock`
/// on `.ephemeral.lock` (clearing stale contents if no peer holds the lock, then downgrading
/// to `LockShared` for the lifetime of the server).
///
/// # Errors
/// Returns an I/O error if directory creation, ownership verification, or `flock` fails.
pub fn prepare_dev_environment() -> std::io::Result<PathBuf> {
    let dir = crate::get_config_dir();
    if !is_ephemeral_mode() {
        if is_dev_instance() {
            create_owner_dir(&dir)?;
        }
        return Ok(dir);
    }

    create_owner_dir(&dir)?;
    let lock_path = dir.join(".ephemeral.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;

    if flock(&lock_file, FlockOperation::NonBlockingLockExclusive).is_ok() {
        clear_ephemeral_contents(&dir)?;
    }
    flock(&lock_file, FlockOperation::LockShared).map_err(std::io::Error::other)?;
    *EPHEMERAL_LOCK_FILE.write() = Some(lock_file);
    Ok(dir)
}

fn create_owner_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing symlinked config directory",
        ));
    }
    let euid = rustix::process::geteuid().as_raw();
    if meta.uid() != euid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "config directory is not owned by current effective UID",
        ));
    }
    Ok(())
}

fn clear_ephemeral_contents(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == ".ephemeral.lock" {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() && !file_type.is_symlink() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_instance_slug() {
        assert_eq!(
            sanitize_instance_slug("  My-Feature.1 "),
            Some("my_feature_1".into())
        );
        assert_eq!(sanitize_instance_slug("---"), None);
        assert_eq!(sanitize_instance_slug(""), None);
    }
}
