# gnome-mcp-sys-utils

Minimal, leaf-level utility crate for environment inspection, isolated `--dev`/`--ephemeral` configuration routing, sandbox/session detection, and CPU-bound screenshot processing. Contains zero D-Bus, GIO, or MCP runtime dependencies.

## Modules

- **`env.rs`:** Declarative `ENV_SPECS` registry of all `GNOME_MCP_*` environment variables, secret masking (`mask_secret`), and zero-allocation boolean parsers (`parse_bool_str`, `env_truthy`).
- **`config_dir.rs`:** Zero-I/O, infallible `get_config_dir()` and `get_stable_config_dir()` path resolvers (`Path::is_absolute()` only, never cached).
- **`dev_mode.rs`:** `CliDevOverrides`, `--dev` (`~/.config/gnome-mcp-server-dev`), `--ephemeral` (`$XDG_RUNTIME_DIR/gnome-mcp-server-ephemeral-<slug>` with `0700` owner permissions and `flock` `.ephemeral.lock`), and `shell_bridge_bus_name()`.
- **`platform.rs`:** `is_flatpak()`, `SessionType` (`Wayland`, `X11`, `Headless`), and `current_desktop()`.
- **`image.rs`:** Single-pass header-bounded screenshot decoder & two-stage downscaler (`encode_inline_screenshot`, `encode_rgba_inline`) producing compact PNG or WebP bytes + base64 strings for multimodal MCP `Content::image` blocks. Callers invoke from async contexts via `tokio::task::spawn_blocking`.
