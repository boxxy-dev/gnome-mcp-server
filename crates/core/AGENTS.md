# gnome-mcp-core

Core orchestration crate for `gnome-mcp-server`. Owns configuration parsing and hot-reloading, policy enforcement, shared async D-Bus connections, typed MCP errors, domain module traits, built-in prompts, and the lock-free `GnomeMcpServer` `ServerHandler`.

## Modules

- **`config.rs`:** `ServerConfig` (`GeneralConfig`, `CaptureConfig`, `DomainsConfig`, `PimConfig` + `MailAccountConfig`, `SecurityConfig`, `KeyringSecurityConfig`) with non-panicking `load_from_dir()` fallback to safe defaults on missing files.
- **`config_watcher.rs`:** `notify-debouncer-mini` (`500ms` debounce) watcher monitoring `<config_dir>` for `config.toml` changes, rebuilding the active `PolicyGuard` + `ToolRouter`, atomically updating `ArcSwap`, and pushing `notifications/tools/list_changed` to connected MCP peers.
- **`policy.rs`:** `PolicyGuard` filtering `ToolRouter` routes (`read_only` mode, disabled domains, `disabled_tools`, `allow_session_power_actions`, `allow_remote_desktop_input`, `gsettings_denylist`, and keyring namespace isolation).
- **`dbus.rs`:** `DbusHub` managing lazy Tokio-native `zbus 6.6` Session and System bus connections, non-activating `probe_bus_name()` (`NameHasOwner`), bounded `call_with_timeout`, and companion GNOME Shell Bridge helper calls.
- **`error.rs`:** Typed `GnomeMcpError` implementing `IntoCallToolResult` (`CallToolResult::error` with actionable remediation hints so LLMs read diagnostic guidance directly).
- **`domain.rs`:** `DomainModule` trait, `DomainHealth`, `HealthStatus`, `ResourceProvider`, and `AppState` tool extractor.
- **`prompts.rs`:** Built-in GNOME desktop MCP Prompts (`setup-workspace`, `focus-mode`, `diagnose-desktop-issue`, `inspect-app-ui`).
- **`server.rs`:** `GnomeMcpServer` implementing `rmcp::ServerHandler` (`Tools`, `Resources`, `Prompts`, `2026-07-28` & `2025-11-25` lifecycle negotiation, and active peer tracking).
