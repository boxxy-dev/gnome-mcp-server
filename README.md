# GNOME MCP Server

A **Model Context Protocol (MCP)** server for the **GNOME Desktop Environment** (GNOME 51+). Built in Rust for **boxxy-terminal**, **opencode**, Claude Code, Goose, and other MCP clients.

No `unsafe_mode` required — uses standard D-Bus, XDG Portals, AT-SPI2, and an optional zero-`eval` GNOME Shell extension.

## Quick Start

### Nightly Binary (Linux x86_64)

Prebuilt nightly binaries (with the companion GNOME Shell extension bundled inside) are published on the [Nightly Release](https://github.com/boxxy-dev/gnome-mcp-server/releases/tag/nightly) page:

```bash
curl -LO https://github.com/boxxy-dev/gnome-mcp-server/releases/download/nightly/gnome-mcp-server-nightly-x86_64-unknown-linux-gnu.tar.gz
tar -xzf gnome-mcp-server-nightly-x86_64-unknown-linux-gnu.tar.gz
install -Dm755 gnome-mcp-server ~/.local/bin/gnome-mcp-server
```

### Build from Source

```bash
cargo install --path crates/app
```

### Post-Install Setup

When `gnome-mcp-server` starts in a GNOME session, it automatically installs and enables the bundled `gnome-mcp-bridge@boxxy.dev` GNOME Shell extension (configurable via `auto_install_extension` in `config.toml` or `GNOME_MCP_AUTO_EXTENSION=0`). You can also manage or verify it manually:

```bash
gnome-mcp-server +extension install
gnome-mcp-server +extension enable

# Check desktop readiness
gnome-mcp-server +doctor
```

> When upgrading to a newer nightly binary, re-run `gnome-mcp-server +extension install` to update the on-disk extension files (and log out/in on Wayland if the extension changed). A standalone `gnome-mcp-bridge@boxxy.dev.shell-extension.zip` is also attached to the nightly release for `gnome-extensions install`.

## MCP Client Setup

Add `gnome-mcp-server` as a `stdio` MCP server in your client:

```json
{
  "mcpServers": {
    "gnome": {
      "command": "gnome-mcp-server",
      "args": []
    }
  }
}
```

Pass `["--read-only"]` to restrict the server to read-only inspection tools.

## CLI Commands

Run diagnostics or test tools directly from the terminal:

```bash
gnome-mcp-server +doctor                        # Check D-Bus, portals, and domain readiness
gnome-mcp-server +tools                         # List active tools, resources, and prompts
gnome-mcp-server +call system_overview          # Run any tool directly
gnome-mcp-server +extension status              # Manage the companion Shell extension
gnome-mcp-server +env                           # Show GNOME_MCP_* environment variables
gnome-mcp-server +version                       # Show version and MCP protocol info
gnome-mcp-server +completions bash              # Generate completions (bash, zsh, fish, nushell)
```

## Configuration

Settings live at `~/.config/gnome-mcp-server/config.toml` and hot-reload automatically (toggle `read_only`, disable domains/tools, configure mail accounts, or customize keyring scoping).

## Tools

### System
- `system_overview` — Snapshot of GNOME session, display, audio, network, and power state.

### Windows & Workspaces
- `window_list` — List open windows.
- `window_get` — Get details for a specific window.
- `window_focus` — Focus and raise a window.
- `window_move_resize` — Move or resize a window.
- `window_snap` — Snap or tile a window to a screen region.
- `window_set_state` — Minimize, maximize, fullscreen, or pin a window.
- `window_close` — Close a window.
- `workspace_list` — List workspaces and active workspace.
- `workspace_switch` — Switch to another workspace.
- `workspace_move_window` — Move a window to another workspace.
- `shell_toggle_overview` — Toggle the GNOME Shell Overview or App Grid.

### Displays & Idle
- `display_get_topology` — Get connected monitors, resolutions, scale, and layout.
- `display_configure_monitors` — Apply monitor layout, resolution, refresh rate, or scale changes.
- `display_get_brightness` — Read screen or keyboard backlight brightness.
- `display_set_brightness` — Set screen or keyboard backlight brightness.
- `display_night_light` — Get or configure Night Light settings.
- `session_inhibit_idle` — Prevent idle/sleep (automatically released on disconnect).
- `session_uninhibit_idle` — Release an active idle/sleep inhibit lock.

### Screen Capture
- `capture_screenshot` — Capture full screen, monitor, window, or region (file or inline image).
- `capture_pick_color` — Pick a pixel color (Hex, RGB, HSL, OKLCH).

### Settings & Appearance
- `appearance_get` — Read theme, color scheme, GNOME 47+ accent color, fonts, and wallpaper.
- `appearance_set` — Update dark/light mode, accent color, theme, fonts, or wallpaper.
- `keybinding_list_custom` — List custom keyboard shortcuts.
- `keybinding_set_custom` — Create or update a custom keyboard shortcut.
- `keybinding_remove_custom` — Remove a custom keyboard shortcut.
- `gsettings_list_schemas` — List available GSettings schemas.
- `gsettings_inspect_schema` — Inspect keys, types, and defaults for a schema.
- `gsettings_get` — Read a GSettings key.
- `gsettings_set` — Write a schema-validated GSettings key.
- `gsettings_reset` — Reset a GSettings key to its default.

### Applications & Files
- `app_search` — Search installed desktop applications (native, Flatpak, Nix).
- `app_inspect` — Inspect `.desktop` metadata for an application.
- `app_launch` — Launch an application.
- `app_open_uri` — Open a URL or file with its default handler.
- `app_reveal_in_files` — Reveal a file or folder in Nautilus (Files).
- `app_mime_handler` — Query or set default MIME handlers.
- `app_autostart_list` — List autostart desktop entries.
- `app_autostart_set` — Enable, disable, or create an autostart entry.

### GNOME Shell Extensions
- `extension_list` — List installed GNOME Shell extensions and states.
- `extension_inspect` — Inspect an extension's metadata, version, and errors.
- `extension_set_enabled` — Enable or disable an extension.
- `extension_open_prefs` — Open an extension's preferences window.

### Audio & Media
- `audio_get_state` — Inspect PipeWire/WirePlumber sinks, sources, and app streams.
- `audio_set_volume` — Set absolute or relative volume.
- `audio_set_mute` — Mute, unmute, or toggle mute.
- `audio_set_default_device` — Switch the default output or input device.
- `media_list_players` — List active MPRIS2 media players and now-playing metadata.
- `media_control` — Play, pause, stop, seek, or skip tracks.

### Network, Bluetooth & Power
- `network_get_status` — Get active connections, IP/DNS info, and VPN status.
- `network_wifi_list` — Scan and list visible Wi-Fi networks.
- `network_wifi_set_enabled` — Turn Wi-Fi on or off.
- `network_connection_activate` — Activate a saved network or VPN connection.
- `network_connection_deactivate` — Disconnect an active connection.
- `bluetooth_get_status` — Get Bluetooth adapter and device status.
- `bluetooth_set_enabled` — Turn Bluetooth on or off.
- `bluetooth_device_connect` — Connect or disconnect a paired Bluetooth device.
- `airplane_mode_set` — Toggle Airplane Mode.
- `power_get_status` — Get battery, AC state, and active power profile.
- `power_set_profile` — Switch between `performance`, `balanced`, and `power-saver`.

### Notifications & Session
- `notification_send` — Send a desktop notification.
- `notification_close` — Dismiss a notification.
- `notification_dnd_get` — Check Do Not Disturb status.
- `notification_dnd_set` — Enable or disable Do Not Disturb.
- `session_get_status` — Check lock state and idle time.
- `session_lock_screen` — Lock the screen.
- `session_power_action` — Log out, suspend, reboot, or power off (disabled by default in config).

### Mail, Calendar, Tasks & Contacts
- `mail_list_accounts` — List configured GNOME Online Accounts and keyring mail accounts.
- `mail_list_folders` — List IMAP folders for an account.
- `mail_list_messages` — Search and list messages with plain-text previews.
- `mail_read_message` — Read a full email message and attachment metadata.
- `mail_create_draft` — Save an email draft via IMAP.
- `mail_send_message` — Send an email via SMTP.
- `pim_list_sources` — List Evolution Data Server calendars, task lists, and address books.
- `calendar_list_events` — List calendar events in a date range.
- `calendar_create_event` — Create a calendar event.
- `calendar_delete_event` — Delete a calendar event.
- `tasks_list` — List tasks.
- `tasks_create` — Create a task.
- `tasks_complete` — Mark a task as completed.
- `tasks_delete` — Delete a task.
- `contacts_search` — Search contacts.
- `contacts_create` — Create a contact.
- `contacts_delete` — Delete a contact.

### Search, Trash & Bookmarks
- `search_files_indexed` — Search indexed files and metadata via LocalSearch (Tracker3).
- `search_shell_providers` — Search across GNOME Shell SearchProvider2 apps.
- `trash_list` — List items in the XDG Trash.
- `trash_move_item` — Move a file or folder to the Trash.
- `trash_restore_item` — Restore an item from the Trash.
- `bookmarks_list_gtk` — List GTK/Nautilus sidebar bookmarks.

### Clipboard & Keyring
- `clipboard_read` — Read text, HTML, or images from the clipboard.
- `clipboard_write` — Write text or HTML to the clipboard.
- `keyring_list_managed` — List secrets managed by `gnome-mcp-server`.
- `keyring_store_secret` — Store a secret in the sandboxed keyring namespace.
- `keyring_get_secret` — Retrieve a managed secret.
- `keyring_delete_secret` — Delete a managed secret.

### Accessibility & Input
- `a11y_inspect_window_tree` — Inspect a window's semantic AT-SPI2 widget tree.
- `a11y_perform_action` — Trigger an accessible action on a UI widget.
- `input_remote_desktop_action` — Synthesize keyboard/pointer input via the RemoteDesktop portal (disabled by default in config).

## Resources & Prompts

- **Resources:** `gnome://system/overview`, `gnome://windows/layout`, `gnome://monitors/topology`, `gnome://settings/appearance`, `gnome://audio/routing`, `gnome://mail/inbox`, `gnome://calendar/agenda`, `gnome://tasks/pending`, `gnome://contacts/directory`
- **Prompts:** `setup-workspace`, `focus-mode`, `diagnose-desktop-issue`, `inspect-app-ui`, `summarize-recent-emails`
