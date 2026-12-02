//! Declarative environment variable registry and safe value parsers.

/// Classification for how `+env` renders an environment variable's runtime value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvSensitivity {
    Public,
    Secret,
}

/// Metadata entry for a single recognized environment variable.
#[derive(Debug, Clone, Copy)]
pub struct EnvSpec {
    pub name: &'static str,
    pub default_hint: &'static str,
    pub sensitivity: EnvSensitivity,
    pub description: &'static str,
}

/// Authoritative registry of all `GNOME_MCP_*` and diagnostic environment variables.
pub const ENV_SPECS: &[EnvSpec] = &[
    EnvSpec {
        name: "GNOME_MCP_CONFIG_DIR",
        default_hint: "~/.config/gnome-mcp-server",
        sensitivity: EnvSensitivity::Public,
        description: "Absolute path override for the server configuration directory.",
    },
    EnvSpec {
        name: "GNOME_MCP_DEV",
        default_hint: "0",
        sensitivity: EnvSensitivity::Public,
        description: "Enable side-by-side isolated development config and .Devel bridge bus.",
    },
    EnvSpec {
        name: "GNOME_MCP_EPHEMERAL",
        default_hint: "0",
        sensitivity: EnvSensitivity::Public,
        description: "Use an flock-coordinated ephemeral runtime config directory.",
    },
    EnvSpec {
        name: "GNOME_MCP_INSTANCE",
        default_hint: "",
        sensitivity: EnvSensitivity::Public,
        description: "Optional instance slug for parallel isolated dev sessions.",
    },
    EnvSpec {
        name: "GNOME_MCP_READ_ONLY",
        default_hint: "0",
        sensitivity: EnvSensitivity::Public,
        description: "Force global read-only mode regardless of config.toml.",
    },
    EnvSpec {
        name: "GNOME_MCP_AUTO_EXTENSION",
        default_hint: "1",
        sensitivity: EnvSensitivity::Public,
        description: "Automatically install and enable the bundled gnome-mcp-bridge@boxxy.dev Shell extension on startup.",
    },
    EnvSpec {
        name: "GNOME_MCP_DEBUG_RPC",
        default_hint: "0",
        sensitivity: EnvSensitivity::Public,
        description: "Emit structured MCP request/response debug traces to stderr.",
    },
    EnvSpec {
        name: "RUST_LOG",
        default_hint: "warn",
        sensitivity: EnvSensitivity::Public,
        description: "Standard env_logger filter directive written exclusively to stderr.",
    },
];

/// Zero-allocation boolean string parser (`1`, `true`, `yes`, `on` -> `Some(true)`).
#[must_use]
pub fn parse_bool_str(raw: &str) -> Option<bool> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("1")
        || s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if s.eq_ignore_ascii_case("0")
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("no")
        || s.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}

/// Returns `true` when the named environment variable is set to a truthy boolean value.
#[must_use]
pub fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .and_then(|v| parse_bool_str(&v))
        .unwrap_or(false)
}

/// Returns `true` when `--debug-rpc` or `GNOME_MCP_DEBUG_RPC=1` is active.
#[must_use]
pub fn debug_rpc_enabled() -> bool {
    crate::dev_mode::cli_debug_rpc() || env_truthy("GNOME_MCP_DEBUG_RPC")
}

/// Returns `true` when `--read-only` or `GNOME_MCP_READ_ONLY=1` is active.
#[must_use]
pub fn read_only_override() -> bool {
    crate::dev_mode::cli_read_only() || env_truthy("GNOME_MCP_READ_ONLY")
}

/// Optional boolean override from `GNOME_MCP_AUTO_EXTENSION`.
#[must_use]
pub fn auto_extension_override() -> Option<bool> {
    std::env::var("GNOME_MCP_AUTO_EXTENSION")
        .ok()
        .and_then(|v| parse_bool_str(&v))
}

/// Terminal-safe secret masker. Reveals a 4-character prefix only when the value
/// has at least 12 printable ASCII characters and no control characters.
#[must_use]
pub fn mask_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::from("(empty)");
    }
    let printable_count = trimmed.chars().take_while(|c| !c.is_control()).count();
    if printable_count == trimmed.chars().count() && printable_count >= 12 {
        let prefix: String = trimmed.chars().take(4).collect();
        format!("{prefix}••••••••")
    } else {
        String::from("••••••••")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bool_str() {
        assert_eq!(parse_bool_str("1"), Some(true));
        assert_eq!(parse_bool_str(" TRUE "), Some(true));
        assert_eq!(parse_bool_str("yes"), Some(true));
        assert_eq!(parse_bool_str("on"), Some(true));
        assert_eq!(parse_bool_str("0"), Some(false));
        assert_eq!(parse_bool_str("false"), Some(false));
        assert_eq!(parse_bool_str("off"), Some(false));
        assert_eq!(parse_bool_str("maybe"), None);
    }

    #[test]
    fn test_mask_secret() {
        assert_eq!(mask_secret(""), "(empty)");
        assert_eq!(mask_secret("short"), "••••••••");
        assert_eq!(mask_secret("abcdefghijklm"), "abcd••••••••");
        assert_eq!(mask_secret("abcd\nefghijklm"), "••••••••");
    }
}
