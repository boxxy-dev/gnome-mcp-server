//! Multimodal GNOME Screenshots (`ContentBlock::Image` + file) and OKLCH Color Picker.

use ashpd::desktop::Color;
use ashpd::desktop::screenshot::Screenshot;
use futures_util::future::BoxFuture;
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, INTERACTIVE_PORTAL_TIMEOUT, SharedState,
};
use gnome_mcp_sys_utils::encode_inline_screenshot;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{CallToolResult, ContentBlock};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use zbus::OwnedVariant;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CaptureScreenshotParams {
    /// Capture mode: `"screen"` (default), `"window"`, or `"interactive"`.
    pub mode: Option<String>,
    /// Numeric `window_id` from `window_list` when `mode == "window"`.
    pub window_id: Option<u64>,
    /// Include window shadow/frame decorations when `mode == "window"` (`true` by default).
    pub include_frame: Option<bool>,
    /// Return a bounded inline multimodal `ContentBlock::Image` directly to the LLM (`true` by default).
    pub return_image: Option<bool>,
    /// Optional explicit output file path (`.png`). Defaults to `$XDG_RUNTIME_DIR/gnome-mcp-captures/shot-<ts>.png`.
    pub output_path: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ScreenshotMetadata {
    pub mode: String,
    pub saved_path: String,
    pub original_width: Option<u32>,
    pub original_height: Option<u32>,
    pub inline_width: Option<u32>,
    pub inline_height: Option<u32>,
    pub inline_mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ColorPickOutput {
    pub hex: String,
    pub srgb_u8: [u8; 3],
    pub rgb_normalized: [f64; 3],
    pub hsl: HslColor,
    pub oklch: OklchColor,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct HslColor {
    pub h_deg: f64,
    pub s_pct: f64,
    pub l_pct: f64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct OklchColor {
    pub l: f64,
    pub c: f64,
    pub h_deg: f64,
}

#[rmcp::tool(
    name = "capture_screenshot",
    description = "Capture a GNOME screenshot (`screen`, `window` by window_id, or `interactive` selection), saving to disk and optionally returning a bounded multimodal image block directly to vision models.",
    annotations(
        title = "Capture GNOME Screenshot",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn capture_screenshot(
    AppState(state): AppState,
    Parameters(params): Parameters<CaptureScreenshotParams>,
) -> GnomeMcpResult<CallToolResult> {
    let mode = params
        .mode
        .as_deref()
        .unwrap_or("screen")
        .trim()
        .to_ascii_lowercase();
    let return_image = params.return_image.unwrap_or(true);
    let dest = resolve_capture_output_path(params.output_path.as_deref())?;

    let saved_path = match mode.as_str() {
        "window" => {
            let wid = params.window_id.ok_or_else(|| {
                GnomeMcpError::InvalidParams(String::from(
                    "`window_id` is required when `mode` is 'window'",
                ))
            })?;
            let include_frame = params.include_frame.unwrap_or(true);
            let proxy = state
                .dbus
                .shell_bridge_proxy("capture_screenshot(window)")
                .await?;
            let bytes: Vec<u8> =
                DbusHub::with_timeout("CaptureWindowPng", DEFAULT_DBUS_TIMEOUT, async {
                    let reply = proxy
                        .call_method("CaptureWindowPng", &(wid, include_frame))
                        .await?;
                    Ok(reply.body().deserialize()?)
                })
                .await?;
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            }
            tokio::fs::write(&dest, &bytes)
                .await
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            dest
        }
        "screen" | "interactive" => {
            let interactive = mode == "interactive";
            capture_via_portal_or_shell(&state, interactive, &dest).await?
        }
        other => {
            return Err(GnomeMcpError::InvalidParams(format!(
                "invalid screenshot mode '{other}'; expected 'screen', 'window', or 'interactive'"
            )));
        }
    };

    if !return_image {
        let meta = ScreenshotMetadata {
            mode,
            saved_path: saved_path.display().to_string(),
            original_width: None,
            original_height: None,
            inline_width: None,
            inline_height: None,
            inline_mime_type: None,
        };
        let summary = serde_json::to_string_pretty(&meta)
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        return Ok(CallToolResult::success(vec![ContentBlock::text(summary)]));
    }

    let raw_bytes = tokio::fs::read(&saved_path)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("failed to read captured screenshot: {e}")))?;
    let cap_cfg = state.policy().config().capture.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        encode_inline_screenshot(
            &raw_bytes,
            cap_cfg.max_inline_dimension,
            cap_cfg.inline_format,
        )
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    let meta = ScreenshotMetadata {
        mode,
        saved_path: saved_path.display().to_string(),
        original_width: Some(encoded.original_width),
        original_height: Some(encoded.original_height),
        inline_width: Some(encoded.output_width),
        inline_height: Some(encoded.output_height),
        inline_mime_type: Some(encoded.mime_type.to_string()),
    };
    let summary =
        serde_json::to_string_pretty(&meta).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    Ok(CallToolResult::success(vec![
        ContentBlock::text(summary),
        ContentBlock::image(encoded.base64, encoded.mime_type),
    ]))
}

#[rmcp::tool(
    name = "capture_pick_color",
    description = "Prompt the user with GNOME's interactive pixel eyedropper and return the selected color in Hex, sRGB (0-255), normalized RGB, HSL, and perceptual OKLCH.",
    annotations(
        title = "Pick Pixel Color on Screen",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn capture_pick_color(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<ColorPickOutput>> {
    let rgb = DbusHub::with_timeout("capture_pick_color", INTERACTIVE_PORTAL_TIMEOUT, async {
        if let Ok(req) = Color::pick().send().await
            && let Ok(c) = req.response()
        {
            return Ok([c.red(), c.green(), c.blue()]);
        }

        // Fallback to `org.gnome.Shell.Screenshot.PickColor` if portal declines non-windowed caller.
        let conn = state.dbus.session().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.gnome.Shell.Screenshot",
            "/org/gnome/Shell/Screenshot",
            "org.gnome.Shell.Screenshot",
        )
        .await?;
        let reply = proxy.call_method("PickColor", &()).await?;
        let map: HashMap<String, OwnedVariant> = reply.body().deserialize()?;
        let val = map.get("color").ok_or_else(|| {
            GnomeMcpError::Internal(String::from("PickColor returned no 'color' entry"))
        })?;
        let tuple: (f64, f64, f64) = val
            .clone()
            .try_into()
            .map_err(|e| GnomeMcpError::Internal(format!("invalid PickColor tuple: {e}")))?;
        Ok(<[f64; 3]>::from(tuple))
    })
    .await?;

    Ok(Json(compute_color_spaces(rgb[0], rgb[1], rgb[2])))
}

async fn capture_via_portal_or_shell(
    state: &SharedState,
    interactive: bool,
    dest: &PathBuf,
) -> GnomeMcpResult<PathBuf> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
    }

    // 1. Prefer the companion `gnome-mcp-bridge@boxxy.dev` Shell extension for silent full-screen
    // captures on Wayland (`org.gnome.Shell.Screenshot` rejects non-allowlisted callers on GNOME 41+,
    // and non-interactive XDG Screenshot Portal calls fail without a focused Wayland client surface).
    if !interactive
        && let Ok(proxy) = state
            .dbus
            .shell_bridge_proxy("capture_screenshot(screen)")
            .await
        && let Ok(bytes) = DbusHub::with_timeout("CaptureScreenPng", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy.call_method("CaptureScreenPng", &(false,)).await?;
            Ok(reply.body().deserialize::<Vec<u8>>()?)
        })
        .await
        && !bytes.is_empty()
    {
        tokio::fs::write(dest, &bytes)
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        return Ok(dest.clone());
    }

    // 2. Try `org.gnome.Shell.Screenshot` when permitted by session policy, then XDG Screenshot Portal.
    if !interactive
        && let Ok(conn) = state.dbus.session().await
        && state
            .dbus
            .bus_is_available(&conn, "org.gnome.Shell.Screenshot")
            .await
        && let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.gnome.Shell.Screenshot",
            "/org/gnome/Shell/Screenshot",
            "org.gnome.Shell.Screenshot",
        )
        .await
        && let Ok(reply) = proxy
            .call_method(
                "Screenshot",
                &(false, false, dest.to_string_lossy().as_ref()),
            )
            .await
        && let Ok((true, filename)) = reply.body().deserialize::<(bool, String)>()
    {
        return Ok(PathBuf::from(filename));
    }

    let portal_uri = DbusHub::with_timeout(
        "portal_screenshot",
        INTERACTIVE_PORTAL_TIMEOUT,
        async move {
            let response = Screenshot::request()
                .interactive(interactive)
                .modal(interactive)
                .send()
                .await
                .map_err(|e| GnomeMcpError::Internal(format!("Screenshot portal failed: {e}")))?
                .response()
                .map_err(|e| {
                    GnomeMcpError::Internal(format!("Screenshot portal cancelled or denied: {e}"))
                })?;
            Ok(response.uri().to_owned())
        },
    )
    .await?;

    let parsed_url = url::Url::parse(portal_uri.as_str()).map_err(|e| {
        GnomeMcpError::Internal(format!("invalid screenshot URI '{portal_uri}': {e}"))
    })?;
    let src_path = parsed_url
        .to_file_path()
        .map_err(|()| GnomeMcpError::Internal(format!("non-file screenshot URI: {portal_uri}")))?;
    if src_path != *dest {
        tokio::fs::copy(&src_path, dest)
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        return Ok(dest.clone());
    }
    Ok(src_path)
}

fn resolve_capture_output_path(explicit: Option<&str>) -> GnomeMcpResult<PathBuf> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(GnomeMcpError::InvalidParams(format!(
                "`output_path` must be an absolute path: '{raw}'"
            )));
        }
        return Ok(path);
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("gnome-mcp-captures");
    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S-%3f");
    Ok(base.join(format!("shot-{ts}.png")))
}

/// Converts normalized `0.0..=1.0` sRGB channels into Hex, 8-bit sRGB, HSL, and perceptual OKLCH.
#[must_use]
pub fn compute_color_spaces(r: f64, g: f64, b: f64) -> ColorPickOutput {
    let r = r.clamp(0.0, 1.0);
    let g = g.clamp(0.0, 1.0);
    let b = b.clamp(0.0, 1.0);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ru = (r * 255.0).round() as u8;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let gu = (g * 255.0).round() as u8;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bu = (b * 255.0).round() as u8;
    let hex = format!("#{ru:02X}{gu:02X}{bu:02X}");

    // sRGB -> HSL
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let delta = max_c - min_c;
    let l_hsl = f64::midpoint(max_c, min_c);
    let s_hsl = if delta.abs() < 1e-9 {
        0.0
    } else {
        delta / (1.0 - (2.0f64.mul_add(l_hsl, -1.0)).abs())
    };
    let mut h_deg = if delta.abs() < 1e-9 {
        0.0
    } else if (max_c - r).abs() < 1e-9 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max_c - g).abs() < 1e-9 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    if h_deg < 0.0 {
        h_deg += 360.0;
    }

    // sRGB -> Linear RGB -> Oklab -> OKLCH (Björn Ottosson reference matrix)
    let to_lin = |c: f64| -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lr = to_lin(r);
    let lg = to_lin(g);
    let lb = to_lin(b);

    let l_lms =
        0.051_445_992_9f64.mul_add(lb, 0.412_221_470_8f64.mul_add(lr, 0.536_332_536_3 * lg));
    let m_lms =
        0.107_396_956_6f64.mul_add(lb, 0.211_903_498_2f64.mul_add(lr, 0.680_699_545_1 * lg));
    let s_lms =
        0.629_978_700_5f64.mul_add(lb, 0.088_302_461_9f64.mul_add(lr, 0.281_718_837_6 * lg));

    let l_c = l_lms.cbrt();
    let m_c = m_lms.cbrt();
    let s_c = s_lms.cbrt();

    let ok_l =
        0.004_072_046_8f64.mul_add(-s_c, 0.210_454_255_3f64.mul_add(l_c, 0.793_617_785_0 * m_c));
    let ok_a = 0.450_593_709_9f64.mul_add(
        s_c,
        1.977_998_495_1f64.mul_add(l_c, -(2.428_592_205_0 * m_c)),
    );
    let ok_b =
        0.808_675_766_0f64.mul_add(-s_c, 0.025_904_037_1f64.mul_add(l_c, 0.782_771_766_2 * m_c));

    let ok_chroma = ok_a.hypot(ok_b);
    let mut ok_hue = if ok_chroma < 1e-7 {
        0.0
    } else {
        ok_b.atan2(ok_a).to_degrees()
    };
    if ok_hue < 0.0 {
        ok_hue += 360.0;
    }

    let round4 = |v: f64| (v * 10_000.0).round() / 10_000.0;
    let round2 = |v: f64| (v * 100.0).round() / 100.0;

    ColorPickOutput {
        hex,
        srgb_u8: [ru, gu, bu],
        rgb_normalized: [round4(r), round4(g), round4(b)],
        hsl: HslColor {
            h_deg: round2(h_deg),
            s_pct: round2(s_hsl * 100.0),
            l_pct: round2(l_hsl * 100.0),
        },
        oklch: OklchColor {
            l: round4(ok_l),
            c: round4(ok_chroma),
            h_deg: round2(ok_hue),
        },
    }
}

#[derive(Debug, Default)]
pub struct CaptureDomain;

impl DomainModule for CaptureDomain {
    fn id(&self) -> &'static str {
        "capture"
    }

    fn description(&self) -> &'static str {
        "Multimodal GNOME screenshots (screen/window/interactive) and OKLCH/Hex pixel color picker"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((capture_screenshot_tool_attr(), capture_screenshot))
            .with_route((capture_pick_color_tool_attr(), capture_pick_color))
    }

    fn check_health<'a>(&'a self, state: &'a Arc<SharedState>) -> BoxFuture<'a, DomainHealth> {
        Box::pin(async move {
            if !state.policy().is_domain_enabled(self.id()) {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Disabled,
                    detail: String::from("Disabled in config.toml"),
                    remediation: None,
                };
            }
            let Ok(conn) = state.dbus.session().await else {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Unavailable,
                    detail: String::from("Session D-Bus unavailable"),
                    remediation: None,
                };
            };
            let has_portal = state
                .dbus
                .bus_is_available(&conn, "org.freedesktop.portal.Desktop")
                .await;
            let has_bridge = state.dbus.is_shell_bridge_active().await;
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if has_portal {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Degraded
                },
                detail: format!(
                    "XdgPortal={}, SingleWindowCapture={}",
                    if has_portal { "ready" } else { "missing" },
                    if has_bridge {
                        "ready (gnome-shell-bridge)"
                    } else {
                        "requires gnome-mcp-bridge@boxxy.dev"
                    }
                ),
                remediation: None,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_color_spaces_adwaita_blue() {
        // Adwaita Blue #3584E4 -> (53, 132, 228)
        let out = compute_color_spaces(53.0 / 255.0, 132.0 / 255.0, 228.0 / 255.0);
        assert_eq!(out.hex, "#3584E4");
        assert_eq!(out.srgb_u8, [53, 132, 228]);
        assert!((out.oklch.l - 0.61).abs() < 0.03);
        assert!(out.oklch.c > 0.14);
    }

    #[test]
    fn test_compute_color_spaces_pure_white() {
        let out = compute_color_spaces(1.0, 1.0, 1.0);
        assert_eq!(out.hex, "#FFFFFF");
        assert!((out.oklch.l - 1.0).abs() < 1e-3);
        assert_eq!(out.oklch.c, 0.0);
    }
}
