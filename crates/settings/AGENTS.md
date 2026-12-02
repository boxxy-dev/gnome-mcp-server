# gnome-mcp-settings

Schema-validated `GSettings` introspection/mutation, GNOME 47+ desktop appearance (color-scheme, accent colors, themes, font scaling, dual light/dark wallpapers), and custom keyboard shortcuts.

All synchronous `gio::SettingsSchemaSource` and `gio::Settings` FFI calls execute exclusively inside `tokio::task::spawn_blocking` workers. Writes validate `glib::Variant` parsing and `SettingsSchemaKey::range_check` prior to commit, gated by `PolicyGuard::check_gsettings_write`.
