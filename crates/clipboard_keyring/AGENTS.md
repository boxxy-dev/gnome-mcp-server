# gnome-mcp-clipboard-keyring

Provides Wayland-first clipboard read/write (via the companion `gnome-mcp-bridge@boxxy.dev` `St.Clipboard` D-Bus methods with automatic fallback to `wl-paste`/`wl-copy` or `xclip`) and **namespace-sandboxed** GNOME Keyring Secret Service operations via `oo7`.

## Security Invariant
All `keyring_store_secret`, `keyring_list_managed`, and `keyring_delete_secret` calls stamp and require `"managed_by" = "gnome-mcp-server"`. `keyring_get_secret` also enforces `"managed_by" = "gnome-mcp-server"` whenever `security.keyring.strict_namespace = true` and `allow_unscoped_read = false` (the default), preventing prompt-injected models from reading or deleting browser, SSH, or GNOME Online Accounts credentials.
