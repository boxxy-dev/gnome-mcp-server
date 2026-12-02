# gnome-mcp-cli

Ghostty/Boxxy-style `+action` CLI parser and headless diagnostic executor for `gnome-mcp-server`.

## Supported `+actions`
- `+version` — Server version, compile-time `GIT_HASH` (`build.rs`), Rust edition, and supported MCP protocol revisions.
- `+env` — Declarative `GNOME_MCP_*` environment variables with secret masking.
- `+doctor` — Concurrent desktop health audit across Session/System D-Bus, GNOME Shell, `gnome-mcp-bridge@boxxy.dev`, and all 13 domain modules.
- `+tools [--json]` — Lists all active MCP tools, `ToolAnnotations`, resources, and prompts.
- `+extension <status|install|enable|disable|pack>` — Idempotently syncs (from compile-time embedded GJS sources targeting GNOME 51+), registers in `org.gnome.shell` `GSettings`, packs, or toggles `gnome-mcp-bridge@boxxy.dev` (also exposing `stdout`-silent `ensure_bundled_extension_installed_and_enabled` for MCP server startup).
- `+call <tool_name> [json_args]` — Invokes any tool over an in-process `rmcp` JSON-RPC duplex transport for instant CLI debugging.
- `+completions <bash|zsh|fish|nushell>` — Emits shell completion scripts.
