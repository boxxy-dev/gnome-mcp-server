# gnome-mcp-scenario-runner

Deterministic, headless End-to-End (E2E) MCP protocol harness driving a real `GnomeMcpServer` (wired with all 13 domain crates) over an in-process `tokio::io::duplex` JSON-RPC pipe using a real `rmcp` client.

Verifies:
1. Full MCP handshake, tool catalog completeness, deterministic alphabetical sorting, `ToolAnnotations` presence, JSON Schema `object` validity, and `boxxy-mcp` 64-char name compatibility.
2. Live `tools/call` execution (`system_overview`) and structured JSON output deserialization.
3. Global `read_only = true` policy enforcement stripping all mutating/destructive tools and blocking write attempts.
4. Dynamic `apply_config` hot-reload broadcasting `notifications/tools/list_changed` to connected MCP clients.
5. `resources/list` + `resources/read` (`gnome://system/overview`) and `prompts/list` + `prompts/get` (`inspect-app-ui`).
