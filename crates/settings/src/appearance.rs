//! High-level GNOME Appearance (Dark/Light, GNOME 47+ Accent Colors, Wallpapers, Fonts)
//! and Custom Keyboard Shortcuts tools.

use crate::gsettings::lookup_schema;
use gio::prelude::*;
use gnome_mcp_core::{AppState, GnomeMcpError, GnomeMcpResult};
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const BACKGROUND_SCHEMA: &str = "org.gnome.desktop.background";
const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_KEYBINDING_SCHEMA: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const CUSTOM_KEYBINDING_BASE: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/";

const ALLOWED_ACCENT_COLORS: &[&str] = &[
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
];

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppearanceState {
    pub color_scheme: String,
    pub dark_mode: bool,
    pub accent_color: Option<String>,
    pub gtk_theme: String,
    pub icon_theme: String,
    pub cursor_theme: String,
    pub font_name: String,
    pub monospace_font_name: String,
    pub text_scaling_factor: f64,
    pub wallpaper_uri: Option<String>,
    pub wallpaper_dark_uri: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppearanceSetParams {
    /// Set dark style (`true` -> `'prefer-dark'`, `false` -> `'default'`).
    pub dark_mode: Option<bool>,
    /// GNOME 47+ accent color: `blue`, `teal`, `green`, `yellow`, `orange`, `red`, `pink`, `purple`, or `slate`.
    pub accent_color: Option<String>,
    /// Text scaling factor (`0.5` to `3.0`, where `1.0` is 100%).
    pub text_scaling_factor: Option<f64>,
    /// Icon theme name (e.g., `"Adwaita"`, `"Papirus"`).
    pub icon_theme: Option<String>,
    /// Cursor theme name (e.g., `"Adwaita"`).
    pub cursor_theme: Option<String>,
    /// Absolute file path or `file://` URI for light-mode desktop wallpaper.
    pub wallpaper_path: Option<String>,
    /// Absolute file path or `file://` URI for dark-mode desktop wallpaper (`picture-uri-dark`).
    pub wallpaper_dark_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CustomKeybindingEntry {
    pub slot_id: String,
    pub path: String,
    pub name: String,
    pub command: String,
    pub binding: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SetCustomKeybindingParams {
    /// Identifier slug (e.g., `"launch-boxxy"` -> `.../custom-keybindings/launch-boxxy/`).
    pub slot_id: String,
    /// Human-readable shortcut label shown in GNOME Settings → Keyboard.
    pub name: String,
    /// Command executed when triggered.
    pub command: String,
    /// GTK accelerator string (e.g., `"<Super>Return"`, `"<Control><Alt>t"`).
    pub binding: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RemoveCustomKeybindingParams {
    /// Slot ID (`"launch-boxxy"`) or full dconf path to remove.
    pub slot_id: String,
}

#[rmcp::tool(
    name = "appearance_get",
    description = "Read GNOME desktop appearance: dark/light color scheme, GNOME 47+ accent color, GTK/icon/cursor themes, font scaling, and light/dark wallpaper URIs.",
    annotations(
        title = "Get GNOME Appearance",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn appearance_get() -> GnomeMcpResult<Json<AppearanceState>> {
    let state = tokio::task::spawn_blocking(read_appearance_sync)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("appearance worker panicked: {e}")))??;
    Ok(Json(state))
}

#[rmcp::tool(
    name = "appearance_set",
    description = "Update GNOME desktop appearance: dark/light style, GNOME 47+ accent color, text scaling factor, icon/cursor theme, and light/dark wallpapers.",
    annotations(
        title = "Set GNOME Appearance",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn appearance_set(
    AppState(state): AppState,
    Parameters(params): Parameters<AppearanceSetParams>,
) -> GnomeMcpResult<Json<AppearanceState>> {
    let policy = state.policy();
    policy.check_gsettings_write(INTERFACE_SCHEMA)?;
    if params.wallpaper_path.is_some() || params.wallpaper_dark_path.is_some() {
        policy.check_gsettings_write(BACKGROUND_SCHEMA)?;
    }

    if let Some(accent) = params.accent_color.as_deref()
        && !ALLOWED_ACCENT_COLORS.contains(&accent.trim().to_ascii_lowercase().as_str())
    {
        return Err(GnomeMcpError::InvalidParams(format!(
            "unsupported accent_color '{accent}'; valid options: {}",
            ALLOWED_ACCENT_COLORS.join(", ")
        )));
    }
    if let Some(scale) = params.text_scaling_factor
        && !(0.5..=3.0).contains(&scale)
    {
        return Err(GnomeMcpError::InvalidParams(format!(
            "text_scaling_factor {scale} must be between 0.5 and 3.0"
        )));
    }

    let updated = tokio::task::spawn_blocking(move || -> GnomeMcpResult<AppearanceState> {
        let iface_schema = lookup_schema(INTERFACE_SCHEMA)?;
        let iface = gio::Settings::new(INTERFACE_SCHEMA);

        if let Some(dark) = params.dark_mode {
            let val = if dark { "prefer-dark" } else { "default" };
            iface
                .set_string("color-scheme", val)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(accent) = params.accent_color.as_deref() {
            if !iface_schema.has_key("accent-color") {
                return Err(GnomeMcpError::ServiceUnavailable {
                    service: "accent-color",
                    detail: String::from("accent-color requires GNOME 47 or newer"),
                });
            }
            iface
                .set_string("accent-color", &accent.trim().to_ascii_lowercase())
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(scale) = params.text_scaling_factor {
            iface
                .set_double("text-scaling-factor", scale)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(icon_theme) = params.icon_theme.as_deref() {
            iface
                .set_string("icon-theme", icon_theme.trim())
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        if let Some(cursor_theme) = params.cursor_theme.as_deref() {
            iface
                .set_string("cursor-theme", cursor_theme.trim())
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }

        if params.wallpaper_path.is_some() || params.wallpaper_dark_path.is_some() {
            let _ = lookup_schema(BACKGROUND_SCHEMA)?;
            let bg = gio::Settings::new(BACKGROUND_SCHEMA);
            if let Some(light_raw) = params.wallpaper_path.as_deref() {
                let uri = normalize_wallpaper_uri(light_raw)?;
                bg.set_string("picture-uri", &uri)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                if params.wallpaper_dark_path.is_none() {
                    let _ = bg.set_string("picture-uri-dark", &uri);
                }
            }
            if let Some(dark_raw) = params.wallpaper_dark_path.as_deref() {
                let uri = normalize_wallpaper_uri(dark_raw)?;
                bg.set_string("picture-uri-dark", &uri)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            }
        }

        gio::Settings::sync();
        read_appearance_sync()
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("appearance worker panicked: {e}")))??;

    Ok(Json(updated))
}

#[rmcp::tool(
    name = "keybinding_list_custom",
    description = "List all user-configured custom keyboard shortcuts in GNOME Settings.",
    annotations(
        title = "List Custom Keybindings",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keybinding_list_custom() -> GnomeMcpResult<Json<Vec<CustomKeybindingEntry>>> {
    let entries = tokio::task::spawn_blocking(list_custom_keybindings_sync)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("keybinding worker panicked: {e}")))??;
    Ok(Json(entries))
}

#[rmcp::tool(
    name = "keybinding_set_custom",
    description = "Create or update a GNOME custom keyboard shortcut (`name`, `command`, `binding`).",
    annotations(
        title = "Set Custom Keybinding",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keybinding_set_custom(
    AppState(state): AppState,
    Parameters(params): Parameters<SetCustomKeybindingParams>,
) -> GnomeMcpResult<Json<CustomKeybindingEntry>> {
    state.policy().check_gsettings_write(MEDIA_KEYS_SCHEMA)?;
    let slug = sanitize_slot_slug(&params.slot_id)?;
    if params.name.trim().is_empty() || params.command.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`name` and `command` must not be empty",
        )));
    }

    let entry = tokio::task::spawn_blocking(move || -> GnomeMcpResult<CustomKeybindingEntry> {
        let _ = lookup_schema(MEDIA_KEYS_SCHEMA)?;
        let _ = lookup_schema(CUSTOM_KEYBINDING_SCHEMA)?;

        let path = format!("{CUSTOM_KEYBINDING_BASE}{slug}/");
        let item = gio::Settings::with_path(CUSTOM_KEYBINDING_SCHEMA, &path);
        item.set_string("name", params.name.trim())
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        item.set_string("command", params.command.trim())
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        item.set_string("binding", params.binding.trim())
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

        let parent = gio::Settings::new(MEDIA_KEYS_SCHEMA);
        let mut paths: Vec<String> = parent
            .strv("custom-keybindings")
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        if !paths.contains(&path) {
            paths.push(path.clone());
            parent
                .set_strv(
                    "custom-keybindings",
                    paths.iter().map(String::as_str).collect::<Vec<_>>(),
                )
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        gio::Settings::sync();

        Ok(CustomKeybindingEntry {
            slot_id: slug,
            path,
            name: params.name.trim().to_string(),
            command: params.command.trim().to_string(),
            binding: params.binding.trim().to_string(),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("keybinding worker panicked: {e}")))??;

    Ok(Json(entry))
}

#[rmcp::tool(
    name = "keybinding_remove_custom",
    description = "Remove a custom keyboard shortcut slot from GNOME Settings.",
    annotations(
        title = "Remove Custom Keybinding",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keybinding_remove_custom(
    AppState(state): AppState,
    Parameters(params): Parameters<RemoveCustomKeybindingParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().check_gsettings_write(MEDIA_KEYS_SCHEMA)?;
    let raw = params.slot_id.trim();
    let target_path = if raw.starts_with('/') && raw.ends_with('/') {
        raw.to_string()
    } else {
        let slug = sanitize_slot_slug(raw)?;
        format!("{CUSTOM_KEYBINDING_BASE}{slug}/")
    };

    let path_for_worker = target_path.clone();
    let removed = tokio::task::spawn_blocking(move || -> GnomeMcpResult<bool> {
        let _ = lookup_schema(MEDIA_KEYS_SCHEMA)?;
        let _ = lookup_schema(CUSTOM_KEYBINDING_SCHEMA)?;
        let parent = gio::Settings::new(MEDIA_KEYS_SCHEMA);
        let before: Vec<String> = parent
            .strv("custom-keybindings")
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let after: Vec<&str> = before
            .iter()
            .map(String::as_str)
            .filter(|p| *p != path_for_worker)
            .collect();
        let existed = after.len() < before.len();
        if existed {
            parent
                .set_strv("custom-keybindings", after)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            let item = gio::Settings::with_path(CUSTOM_KEYBINDING_SCHEMA, &path_for_worker);
            item.reset("name");
            item.reset("command");
            item.reset("binding");
            gio::Settings::sync();
        }
        Ok(existed)
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("keybinding worker panicked: {e}")))??;

    Ok(Json(serde_json::json!({
        "removed": removed,
        "path": target_path,
    })))
}

pub(crate) fn read_appearance_sync() -> GnomeMcpResult<AppearanceState> {
    let iface_schema = lookup_schema(INTERFACE_SCHEMA)?;
    let iface = gio::Settings::new(INTERFACE_SCHEMA);
    let color_scheme = iface.string("color-scheme").to_string();
    let accent_color = iface_schema
        .has_key("accent-color")
        .then(|| iface.string("accent-color").to_string());

    let (wallpaper_uri, wallpaper_dark_uri) = if lookup_schema(BACKGROUND_SCHEMA).is_ok() {
        let bg = gio::Settings::new(BACKGROUND_SCHEMA);
        (
            Some(bg.string("picture-uri").to_string()),
            Some(bg.string("picture-uri-dark").to_string()),
        )
    } else {
        (None, None)
    };

    Ok(AppearanceState {
        dark_mode: color_scheme == "prefer-dark",
        color_scheme,
        accent_color,
        gtk_theme: iface.string("gtk-theme").to_string(),
        icon_theme: iface.string("icon-theme").to_string(),
        cursor_theme: iface.string("cursor-theme").to_string(),
        font_name: iface.string("font-name").to_string(),
        monospace_font_name: iface.string("monospace-font-name").to_string(),
        text_scaling_factor: iface.double("text-scaling-factor"),
        wallpaper_uri,
        wallpaper_dark_uri,
    })
}

fn list_custom_keybindings_sync() -> GnomeMcpResult<Vec<CustomKeybindingEntry>> {
    let _ = lookup_schema(MEDIA_KEYS_SCHEMA)?;
    let _ = lookup_schema(CUSTOM_KEYBINDING_SCHEMA)?;
    let parent = gio::Settings::new(MEDIA_KEYS_SCHEMA);
    let paths = parent.strv("custom-keybindings");

    let mut entries = Vec::with_capacity(paths.len());
    for p in paths {
        let path = p.to_string();
        if !path.starts_with('/') || !path.ends_with('/') {
            continue;
        }
        let slot_id = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&path)
            .to_string();
        let item = gio::Settings::with_path(CUSTOM_KEYBINDING_SCHEMA, &path);
        entries.push(CustomKeybindingEntry {
            slot_id,
            path,
            name: item.string("name").to_string(),
            command: item.string("command").to_string(),
            binding: item.string("binding").to_string(),
        });
    }
    Ok(entries)
}

fn normalize_wallpaper_uri(raw: &str) -> GnomeMcpResult<String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let path = Path::new(rest);
        if !path.exists() {
            return Err(GnomeMcpError::NotFound(format!(
                "wallpaper file does not exist: {}",
                path.display()
            )));
        }
        return Ok(trimmed.to_string());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(GnomeMcpError::InvalidParams(format!(
            "wallpaper path must be absolute or a file:// URI: '{trimmed}'"
        )));
    }
    if !path.exists() {
        return Err(GnomeMcpError::NotFound(format!(
            "wallpaper file does not exist: {}",
            path.display()
        )));
    }
    url::Url::from_file_path(path)
        .map(url::Url::into)
        .map_err(|()| GnomeMcpError::InvalidParams(format!("invalid file path: '{trimmed}'")))
}

fn sanitize_slot_slug(raw: &str) -> GnomeMcpResult<String> {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        }
    }
    let cleaned = out.trim_matches(|c| c == '-' || c == '_').to_string();
    if cleaned.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "slot_id must contain ASCII alphanumeric characters",
        )));
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_slot_slug() {
        assert_eq!(
            sanitize_slot_slug("Launch-Boxxy_1").unwrap(),
            "launch-boxxy_1"
        );
        assert!(sanitize_slot_slug("///").is_err());
    }

    #[test]
    fn test_normalize_wallpaper_uri_with_temp_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("synthetic_bg.png");
        std::fs::write(&file, b"synthetic").expect("write");
        let uri = normalize_wallpaper_uri(&file.to_string_lossy()).expect("valid file uri");
        assert!(uri.starts_with("file:///"));
    }
}
