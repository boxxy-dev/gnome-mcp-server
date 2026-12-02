# gnome-mcp-server (`crates/app`)

Top-level composition crate and binary entry point (`gnome-mcp-server`).

- **`src/lib.rs`:** `default_domain_modules()` and `build_default_server(config_dir, config)` assembling all 13 GNOME domain crates into a single `GnomeMcpServer` instance (reused by `crates/scenario_runner`).
- **`src/main.rs`:** Configures `stderr`-strict `env_logger`, parses CLI `+actions` and `--dev`/`--ephemeral` overrides, runs headless `+actions`, or starts the non-blocking `rmcp::transport::io::stdio_pipes()` MCP server alongside `spawn_config_watcher` and clean lease teardown on shutdown.
