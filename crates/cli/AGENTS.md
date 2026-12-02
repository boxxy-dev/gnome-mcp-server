# gnome-mcp-cli

Ghostty/Boxxy-style `+action` CLI parser and headless diagnostic executor for `gnome-mcp-server`.

## Supported `+actions`
- `+version` — Server version, Rust edition, and supported MCP protocol revisions.
- `+env` — Declarative `GNOME_MCP_*` environment variables with secret masking.
- `+doctor` — Concurrent desktop health audit across Session/System D-Bus, GNOME Shell, `gnome-mcp-bridge@boxxy.dev`, and all 13 domain modules.
- `+tools [--json]` — Lists all active MCP tools, `ToolAnnotations`, resources, and prompts.
- `+extension <status|install|enable|disable|pack>` — Installs (from compile-time embedded GJS sources), packs, or toggles `gnome-mcp-bridge@boxxy.dev`.
- `+call <tool_name> [json_args]` — Invokes any tool over an in-process `rmcp` JSON-RPC duplex transport for instant CLI debugging.
- `+completions <bash|zsh|fish|nushell>` — Emits shell completion scripts.
