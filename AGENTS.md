# GNOME-MCP-Server Agents & Architecture

`gnome-mcp-server` is a high-performance, security-hardened, modular **Model Context Protocol (MCP)** server written in Rust for full-spectrum operation of the **GNOME Desktop Environment** (GNOME 51+, Wayland-first with graceful X11 fallback).

It is designed as a first-class desktop authority for **`boxxy-terminal`** (`boxxy-mcp` / Boxxy Claw), **`opencode`**, and any standards-compliant MCP client (Goose, Claude Code, Cursor, Codex, Local LLM clients). Unlike basic desktop wrappers that rely on `org.gnome.Shell.Eval` in `unsafe_mode`, `gnome-mcp-server` pairs pure-Rust async D-Bus/Portal/AT-SPI2 crates with an optional, zero-`eval` companion GNOME Shell extension (`gnome-mcp-bridge@boxxy.dev`) to safely inspect and operate every layer of GNOME.

---

## Observability, CLI & Isolated Dev Modes

Following `boxxy-terminal` conventions, `gnome-mcp-server` provides deep runtime visibility and clean isolation:

- **Ghostty/Boxxy-Style CLI (`gnome-mcp-cli` + `gnome_mcp_sys_utils::env`):** Follows the `gnome-mcp-server [+action] [options]` grammar:
  - **Without a `+action`:** Starts the MCP server over non-blocking Linux `stdio` pipes (`rmcp::transport::io::stdio_pipes()`) by default. On GNOME sessions (outside `--ephemeral` mode, controlled by `general.auto_install_extension = true` and `GNOME_MCP_AUTO_EXTENSION`), it automatically syncs and enables the bundled `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension in the background without touching `stdout`. In `stdio` mode, `stdout` is reserved **exclusively** for JSON-RPC frames; all logs and diagnostics write strictly to `stderr` or optional rotating log files.
  - **With a `+action`:** Executes headlessly and exits immediately:
    - `+version` — Prints server version, Git commit hash, Rust toolchain, and supported MCP protocol versions (`2026-07-28` / `2025-11-25`).
    - `+doctor` — Audits Session D-Bus, System D-Bus, AT-SPI2 Accessibility Bus, GNOME Shell version, `gnome-mcp-bridge@boxxy.dev` extension status, XDG Desktop Portals, PipeWire/WirePlumber, NetworkManager, BlueZ, UPower, Evolution Data Server, and LocalSearch/Tracker3, rendering a capability readiness matrix.
    - `+env` — Lists all declarative `GNOME_MCP_*` environment variables from `ENV_SPECS` (with automatic secret masking).
    - `+tools` — Dumps registered MCP tools, resources, prompts, `ToolAnnotations`, and active policy states (`enabled`, `read_only`, `disabled`).
    - `+extension <status|install|enable|disable|pack>` — Installs, symlinks, packs, or toggles the companion `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension.
    - `+call <tool_name> [json_args]` — Invokes any tool directly from the terminal for zero-friction debugging without an LLM client.
    - `+completions <bash|zsh|fish|nushell>` — Generates shell completions.
- **Config Root & Side-by-Side Dev Modes (`gnome-mcp-sys-utils`):**
  - All persistent configuration resolves through `gnome_mcp_sys_utils::get_config_dir()` (infallible, uncached, zero-I/O `Path::is_absolute()` check).
  - Standard installs use `~/.config/gnome-mcp-server/`.
  - Override explicitly via `--config-dir <absolute-path>` or `GNOME_MCP_CONFIG_DIR=<absolute-path>` (relative or whitespace-only paths are rejected with a warning).
  - **`--dev` (`GNOME_MCP_DEV=1`):** Isolates configuration under `~/.config/gnome-mcp-server-dev/` and targets `dev.boxxy.GnomeMcp.Bridge1.Devel` when testing bridge changes alongside a stable session.
  - **`--ephemeral` (`GNOME_MCP_EPHEMERAL=1`):** Uses an `flock`-coordinated runtime directory (`$XDG_RUNTIME_DIR/gnome-mcp-server-ephemeral`) with clean factory defaults for deterministic E2E runs.
- **RPC Payload Auditing:** Pass `--debug-rpc` or set `GNOME_MCP_DEBUG_RPC=1` to emit structured request/response traces (with secret redaction on keyring payloads) to `stderr` on the `mcp-rpc` log target.

---

## Technology Stack

- **Language:** Rust 2024 (`v1.98+`), formatted with `edition = "2024"` and `style_edition = "2024"`.
- **MCP SDK:** `rmcp` v3.12+ (`server`, `macros`, `schemars`, `transport-io`, optional `transport-streamable-http-server`), supporting MCP `2026-07-28` and `2025-11-25`, SEP-2106 native `structured_content`, multimodal `ContentBlock::Image`, MCP Resources + Subscriptions, MCP Prompts, and `notifications/tools/list_changed`.
- **Async Runtime & Channels:** `tokio` v1.54+ (`full`), `async-channel` v2.5, `futures-util` v0.3, `parking_lot` v0.13, `arc-swap` v1.9.
- **D-Bus & Portals:**
  - `zbus` v6.6+ (`default-features = false, features = ["tokio", "proxy", "tracing", "p2p"]` — pure Rust, Tokio-native without blocking GLib main loops).
  - `ashpd` v0.14+ (Tokio/zbus XDG Desktop Portals: Screenshot, Screencast, PickColor, Wallpaper, OpenUri, Notification, Inhibit, GlobalShortcuts, RemoteDesktop).
  - `oo7` v0.7+ (Tokio/zbus Secret Service & Flatpak Secret Portal).
- **Desktop Domain Libraries:**
  - `atspi` (pure-Rust async AT-SPI2 over `zbus` for semantic GTK/GNOME UI tree inspection and actions).
  - `async-imap` + `tokio-rustls` + `mail-parser` + `lettre` (pure-Rust headless IMAP/SMTP + RFC 5322 MIME/HTML-to-text mail engine backed by `org.gnome.OnlineAccounts` OAuth2/passwords and `oo7` Secret Service).
  - `calcard` v1.2+ (`stalwartlabs/stalwart` `crates/calcard` — RFC 5545 iCalendar & RFC 6350 vCard parsing, timezone resolution, and folded serialization for Evolution Data Server).
  - `gio` v0.22 (`v2_80`, strictly isolated behind `tokio::task::spawn_blocking` workers for `GSettingsSchemaSource` introspection, `GSettings` writes, `.desktop` `GAppInfo` queries, and XDG Trash operations).
  - `image` v0.25 (`png`, `jpeg`, `webp` with header-first `image::Limits` bomb guards and `[profile.dev.package.*] opt-level = 2` for fast multimodal screenshot encoding in dev builds).
- **Configuration & Hot-Reload:** `toml` v1.2, `serde` / `serde_json`, `schemars`, `notify` v9.0 + `notify-debouncer-mini` v0.8 (`tokio` feature).
- **GNOME Shell Companion Extension (`extension/`):** GJS ESM targeting **GNOME Shell 51+**, exposing `dev.boxxy.GnomeMcp.Bridge1` over `Gio.DBus` with zero `eval()` and zero `unsafe_mode` requirement.

---

## Coding Guidelines

### 1. Rust Code Style & Workspace Lints
- **Strict Workspace Lints:** Enforce `rust_2018_idioms = "deny"`, `unused_must_use = "deny"`, `unreachable_pub = "deny"`, and workspace-wide Clippy `all`, `correctness`, `suspicious`, `complexity`, `perf`, `style`, `pedantic`, `type_complexity`, and `nursery` at `warn`.
- **Inline Comments:** Write short, high-signal inline comments explaining *why* a non-obvious D-Bus signature, Wayland activation handoff, portal fallback, or schema invariant exists. Do not narrate obvious Rust syntax. Keep comments accurate when refactoring.

### 2. Modularity & Crate Boundaries
- **File Length Guideline (~900 LOC):** Keep source files around **900 lines of code** where natural domain boundaries exist. **Cohesion and clarity always trump arbitrary line limits** — never split a cohesive state machine or D-Bus proxy module artificially if doing so scatters a single responsibility. Split only along real domain seams.
- **Directory Modules & Thin `lib.rs`:** Organize multi-part crates with directory modules (`windows/mod.rs`, `windows/workspace.rs`, `windows/tiling.rs`). Keep `lib.rs` strictly for module declarations, capability registration, and clean public re-exports.
- **Crate-Per-Domain Architecture:** Every GNOME subsystem lives in its own focused library crate under `crates/`. Domain crates depend **downward** only on `gnome-mcp-core` and `gnome-mcp-sys-utils` — **never horizontally** on peer domain crates. Cross-domain workflows belong in MCP Prompts or the top-level server router.

### 3. Concurrency, D-Bus & Blocking Isolation
- **Zero Blocking on Tokio Workers:** Never run synchronous `gio::Settings`, `gio::AppInfo`, synchronous file I/O, child CLI fallbacks (`wpctl`), or CPU-heavy screenshot downscaling/encoding directly on an async Tokio task. Always wrap blocking/CPU work in `tokio::task::spawn_blocking`.
- **Resilient D-Bus Lifecycle:** Reuse shared Session, System, and AT-SPI2 `zbus::Connection` handles via `DbusHub`. Always apply bounded method timeouts (default `5s` for D-Bus state calls; `60s` for interactive user portals like `PickColor` or `RemoteDesktop` consent), handle `ServiceUnknown` / uninstalled daemons gracefully with actionable structured errors, and use `NO_AUTO_START` when merely probing service presence in `+doctor`.
- **Lease Hygiene:** Any session inhibit lock (idle/sleep/shortcuts), screencast stream, or D-Bus signal subscription acquired during a server session **must** be tied to an RAII drop guard / cancellation token so client disconnect (`stdio` EOF) immediately releases all desktop locks.

### 4. Security, Privacy & Tool Annotations
- **Never Require `global.context.unsafe_mode = true`:** Never execute unvalidated or string-interpolated JavaScript via `org.gnome.Shell.Eval`. All Shell-internal operations go through the typed `dev.boxxy.GnomeMcp.Bridge1` extension interface or standard XDG Portals / Mutter D-Bus APIs.
- **Accurate `ToolAnnotations`:** Every MCP tool **must** set explicit `rmcp` `ToolAnnotations`:
  - `read_only_hint = true` for pure queries/inspections (enabling parallel execution in `boxxy-claw` and zero-prompt execution in `opencode`).
  - `destructive_hint = true` for irreversible or high-impact operations (closing/killing windows, deleting secrets/calendar events, disconnecting active network links, logging out/powering off, modifying custom keybindings) so MCP clients trigger user `ApprovalHandler` confirmation.
  - `idempotent_hint` and `open_world_hint` set accurately per tool.
- **Keyring Namespace Isolation (CRITICAL):** `gnome-mcp-clipboard-keyring` must **never** allow unrestricted wildcard dumps of the user's default login keyring (which holds browser cookies, SSH keys, and GNOME Online Accounts tokens). By default, keyring `store`/`lookup`/`search`/`delete` operations are strictly scoped to items carrying attribute `"managed_by" = "gnome-mcp-server"` (or explicit `allowed_attributes` / dedicated collection configured by the user in `config.toml`).
- **Multimodal Output Bounds:** Screenshots returned inline as `ContentBlock::Image` must pass through `gnome-mcp-sys-utils` bounded decoding/downscaling (default max long edge `1920px`, WebP/PNG size cap, header-first `image::Limits` verification) to protect LLM context windows and memory.

### 5. Technical Integrity & Testing
- **No Hardcoded Local Paths, User Data, or Session Artifacts in Tests (CRITICAL):** NEVER use hardcoded local paths (e.g., `/home/user/...`), machine-specific device/monitor names, personal calendar/contact data, Wi-Fi SSIDs, or strings copied from manual sessions in tests, fixtures, or source code. Strictly use synthetic fixtures, `tempfile::tempdir()`, dynamically generated `image::RgbaImage` buffers, and RFC-2606 example domains (`https://example.com/...`).
- **Trait-Abstracted Backends & Private D-Bus Tests:** Domain crates should separate D-Bus/portal transport traits or connect to isolated `zbus` connections so every tool's parameter validation, GVariant conversion, error mapping, and policy enforcement is verifiable via `cargo test` on headless CI without mutating the developer's live GNOME desktop.
- **Deterministic E2E Verification (`scenario-runner`):** All MCP protocol flows (`initialize`, `server/discover`, `tools/list`, `tools/call`, `resources/list`, `resources/read`, `notifications/tools/list_changed` on config hot-reload) must be tested end-to-end via `cargo test -p gnome-mcp-scenario-runner`.

### 6. GNOME Shell 51+ Extension Rules (`extension/`)
When working on the companion `gnome-mcp-bridge@boxxy.dev` Shell extension:
- **Zero Synchronous I/O:** Never use `call_sync` or synchronous `Gio.File` reads on the GNOME Shell main thread.
- **Synchronous `disable()`:** GNOME Shell 51+ forbids `async disable()`. Every `Gio.DBusExportedObject`, signal handler, `Gio.bus_watch_name`, and source timer registered in `enable()` **must** be cleanly unexported/disconnected in `disable()` (which runs on every screen lock).
- **Static Review Compliance:** Validate extension changes with GNOME's `shexli` static analyzer and `gnome-extensions pack`.

---

## Workspace Crates

1. **`gnome-mcp-server` (`crates/app`)** — Binary entry point & composition root: CLI dispatch before runtime boot, `stderr`-strict logging, config hot-reload watcher, signal/EOF teardown, and server transport runner.
2. **`gnome-mcp-sys-utils` (`crates/sys_utils`)** — Leaf utilities: `ENV_SPECS`, `get_config_dir()`, `--dev`/`--ephemeral` `flock` dirs, Flatpak/sandbox host-spawn helpers, and bounded `spawn_blocking` screenshot image processing.
3. **`gnome-mcp-core` (`crates/core`)** — Core engine: `DbusHub` (Session, System, AT-SPI2), `PolicyGuard` & `ServerConfig`, typed `GnomeMcpError` -> MCP error/output mappers, capability probing, and `rmcp` `ServerHandler` router composition.
4. **`gnome-mcp-cli` (`crates/cli`)** — Headless `+action` parser and executors (`+version`, `+doctor`, `+env`, `+tools`, `+extension`, `+call`, `+completions`).
5. **`gnome-mcp-windows` (`crates/windows`)** — Window management, workspaces, snapping/tiling, multi-monitor window throw, Overview/AppGrid triggers, and Wayland activation tokens (via Shell Bridge + Introspect fallback).
6. **`gnome-mcp-display` (`crates/display`)** — `org.gnome.Mutter.DisplayConfig` monitor topology/resolution/refresh/scale/HDR/orientation, Night Light, screen/keyboard brightness, and RAII idle/sleep inhibition.
7. **`gnome-mcp-capture` (`crates/capture`)** — Full/monitor/window/region screenshots (file + multimodal base64 image), interactive/coordinate pixel Color Picker (Hex/RGB/HSL/OKLCH), and bounded PipeWire/Mutter screencast clips.
8. **`gnome-mcp-settings` (`crates/settings`)** — Schema-validated GSettings introspection/mutation, Dark/Light style, GNOME 47+ accent colors, themes, fonts, wallpapers, and custom keyboard shortcuts.
9. **`gnome-mcp-apps` (`crates/apps`)** — Installed `.desktop` discovery (native/Flatpak/Nix), app launching, MIME default handlers, URI opening, Nautilus reveal (`FileManager1`), and autostart management.
10. **`gnome-mcp-shell-ext` (`crates/shell_ext`)** — `org.gnome.Shell.Extensions` lifecycle: list, inspect errors/versions, enable/disable, open preferences, and manage extension settings.
11. **`gnome-mcp-audio-media` (`crates/audio_media`)** — PipeWire/WirePlumber sink/source/stream routing & volume/mute + full MPRIS2 multi-player media control and metadata inspection.
12. **`gnome-mcp-connectivity` (`crates/connectivity`)** — NetworkManager (Wi-Fi scan/connect, VPN, IP/DNS status), BlueZ + GSD Rfkill (Bluetooth devices, pairing state, Airplane mode), and UPower + PowerProfiles (`performance`/`balanced`/`power-saver`).
13. **`gnome-mcp-notifications` (`crates/notifications`)** — Desktop notification sending/closing, Do Not Disturb (`show-banners`), and `SessionManager`/`ScreenSaver`/`logind` lock/idle/session control.
14. **`gnome-mcp-pim` (`crates/pim`)** — GNOME Online Accounts (`org.gnome.OnlineAccounts`) + keyring headless IMAP/SMTP Mail (`mail_list_accounts`, `mail_list_folders`, `mail_list_messages`, `mail_read_message`, `mail_create_draft`, `mail_send_message`, `gnome://mail/inbox`) and Evolution Data Server (`calcard` iCal/vCard) full read/write tools + MCP Resources for GNOME Calendar, Tasks, and Contacts.
15. **`gnome-mcp-search` (`crates/search`)** — LocalSearch / Tracker3 indexed desktop full-text & metadata search, `org.gnome.Shell.SearchProvider2` federation across GNOME apps, XDG Trash management, and GTK bookmarks.
16. **`gnome-mcp-clipboard-keyring` (`crates/clipboard_keyring`)** — Wayland-aware clipboard read/write (text/HTML/images) and namespace-sandboxed `oo7` Secret Service keyring tools.
17. **`gnome-mcp-a11y` (`crates/a11y`)** — AT-SPI2 semantic widget tree inspection, accessible action invocation, and portal-consented Mutter `RemoteDesktop` (libei) input synthesis.
18. **`gnome-mcp-scenario-runner` (`crates/scenario_runner`)** — Deterministic, headless E2E MCP client/server test harness with mock D-Bus services and isolated `--ephemeral` configs.

---

## Development Protocol

- **Git (CRITICAL):** **NEVER COMMIT.** The AI must NEVER automatically run `git commit`, `git tag`, or `git push`. All Git staging, commits, and pushes are performed manually by the user ONLY.
- **Commit Message Style (When Requested):**
  1. **Conventional Title Tags:** `<type>(<scope>): <concise summary>` (e.g., `feat(windows): ...`, `fix(capture): ...`, `refactor(core): ...`, `docs(agents): ...`).
  2. **User-Friendly & Proportional:** Focus on user/client-visible capabilities rather than internal variable names, keeping length proportional to the change.
  3. **Full-Width Unwrapped Paragraphs:** Never hard-wrap prose paragraphs at 72/80 columns; write each paragraph as a single unwrapped line separated by blank lines.
- **MCP Documentation Lookup:** Always use the **Context7 MCP** server to verify current APIs for `rmcp`, `zbus`, `ashpd`, `oo7`, `atspi`, `calcard`, and `schemars` before writing integration code.
- **Living Documentation:** Keep this root `AGENTS.md` and per-crate `crates/<name>/AGENTS.md` files synchronized whenever adding new crates, tools, resources, or D-Bus contracts.
