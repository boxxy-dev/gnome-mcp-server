//! PipeWire/WirePlumber audio device routing and MPRIS2 media player control.

use futures_util::future::BoxFuture;
use gnome_mcp_core::dbus::{dict_i32, dict_string, dict_u64};
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, PolicyGuard, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use zbus::OwnedVariant;

pub const AUDIO_ROUTING_URI: &str = "gnome://audio/routing";
const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AudioNodeInfo {
    pub id: u32,
    pub name: String,
    pub is_default: bool,
    pub volume_percent: Option<u32>,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AudioRoutingState {
    pub sinks: Vec<AudioNodeInfo>,
    pub sources: Vec<AudioNodeInfo>,
    pub streams: Vec<AudioNodeInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AudioSetVolumeParams {
    /// `PipeWire` node ID from `audio_get_state`, `"@DEFAULT_AUDIO_SINK@"` (default), or `"@DEFAULT_AUDIO_SOURCE@"`.
    pub target: Option<String>,
    /// Volume percentage (`0..=150` when `allow_overdrive = true`, otherwise clamped to `0..=100`).
    pub volume_percent: u32,
    /// If `true`, `volume_percent` is applied as a relative step in `direction` (`"up"` or `"down"`).
    #[serde(default)]
    pub relative: bool,
    /// Relative step direction (`"up"` or `"down"`).
    pub direction: Option<String>,
    /// Allow volume above 100% up to 150%.
    #[serde(default)]
    pub allow_overdrive: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AudioSetMuteParams {
    /// `PipeWire` node ID, `"@DEFAULT_AUDIO_SINK@"` (default), or `"@DEFAULT_AUDIO_SOURCE@"`.
    pub target: Option<String>,
    /// `"mute"`, `"unmute"`, or `"toggle"`.
    pub action: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AudioSetDefaultParams {
    /// Numeric `PipeWire` sink or source ID from `audio_get_state`.
    pub node_id: u32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct MediaPlayerInfo {
    pub bus_name: String,
    pub player_id: String,
    pub identity: Option<String>,
    pub playback_status: String,
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub art_url: Option<String>,
    pub length_microseconds: Option<u64>,
    pub position_microseconds: Option<i64>,
    pub shuffle: Option<bool>,
    pub loop_status: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MediaControlParams {
    /// Transport action: `play`, `pause`, `play_pause`, `stop`, `next`, `previous`, `seek`, `set_shuffle`, or `set_loop`.
    pub action: String,
    /// Optional `player_id` or `bus_name` (defaults to the first currently playing player, or first available player).
    pub player: Option<String>,
    /// Relative seek offset in seconds (positive or negative) when `action == "seek"`.
    pub seek_seconds: Option<f64>,
    /// Target boolean when `action == "set_shuffle"`.
    pub shuffle: Option<bool>,
    /// Loop mode (`"None"`, `"Track"`, `"Playlist"`) when `action == "set_loop"`.
    pub loop_status: Option<String>,
}

#[rmcp::tool(
    name = "audio_get_state",
    description = "Inspect PipeWire/WirePlumber audio output sinks, input microphone sources, active streams, volumes, and mute flags.",
    annotations(
        title = "Get GNOME Audio Routing State",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn audio_get_state() -> GnomeMcpResult<Json<AudioRoutingState>> {
    Ok(Json(read_wpctl_state().await?))
}

#[rmcp::tool(
    name = "audio_set_volume",
    description = "Set absolute or relative PipeWire audio volume on a sink, source, or stream.",
    annotations(
        title = "Set Audio Volume",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn audio_set_volume(
    AppState(state): AppState,
    Parameters(params): Parameters<AudioSetVolumeParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("audio_set_volume")?;
    let target = sanitize_wpctl_target(params.target.as_deref())?;
    let cap = if params.allow_overdrive { 150 } else { 100 };
    let pct = params.volume_percent.min(cap);

    let vol_arg = if params.relative {
        let sign = match params.direction.as_deref().unwrap_or("up").trim() {
            "up" | "+" => "+",
            "down" | "-" => "-",
            other => {
                return Err(GnomeMcpError::InvalidParams(format!(
                    "invalid direction '{other}'; expected 'up' or 'down'"
                )));
            }
        };
        format!("{pct}%{sign}")
    } else {
        format!("{pct}%")
    };

    let limit_str = if params.allow_overdrive { "1.5" } else { "1.0" };
    run_wpctl(&["set-volume", "-l", limit_str, &target, &vol_arg]).await?;
    let current = read_wpctl_get_volume(&target).await.ok();
    Ok(Json(serde_json::json!({
        "target": target,
        "applied": vol_arg,
        "current": current,
    })))
}

#[rmcp::tool(
    name = "audio_set_mute",
    description = "Mute, unmute, or toggle mute on a PipeWire sink, source, or stream.",
    annotations(
        title = "Mute or Unmute Audio Device",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn audio_set_mute(
    AppState(state): AppState,
    Parameters(params): Parameters<AudioSetMuteParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().require_mutation_allowed("audio_set_mute")?;
    let target = sanitize_wpctl_target(params.target.as_deref())?;
    let flag = match params.action.trim().to_ascii_lowercase().as_str() {
        "mute" | "true" | "1" => "1",
        "unmute" | "false" | "0" => "0",
        "toggle" => "toggle",
        other => {
            return Err(GnomeMcpError::InvalidParams(format!(
                "invalid mute action '{other}'; expected 'mute', 'unmute', or 'toggle'"
            )));
        }
    };
    run_wpctl(&["set-mute", &target, flag]).await?;
    let current = read_wpctl_get_volume(&target).await.ok();
    Ok(Json(serde_json::json!({
        "target": target,
        "action": params.action,
        "current": current,
    })))
}

#[rmcp::tool(
    name = "audio_set_default_device",
    description = "Switch the default GNOME PipeWire audio output sink or input microphone source by numeric node_id.",
    annotations(
        title = "Set Default Audio Sink or Source",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn audio_set_default_device(
    AppState(state): AppState,
    Parameters(params): Parameters<AudioSetDefaultParams>,
) -> GnomeMcpResult<Json<AudioRoutingState>> {
    state
        .policy()
        .require_mutation_allowed("audio_set_default_device")?;
    run_wpctl(&["set-default", &params.node_id.to_string()]).await?;
    Ok(Json(read_wpctl_state().await?))
}

#[rmcp::tool(
    name = "media_list_players",
    description = "Discover active MPRIS2 media players (Spotify, Amberol, Firefox, Celluloid, etc.) and inspect their current track metadata and playback status.",
    annotations(
        title = "List MPRIS2 Media Players",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn media_list_players(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<Vec<MediaPlayerInfo>>> {
    let conn = state.dbus.session().await?;
    Ok(Json(discover_mpris_players(&conn).await?))
}

#[rmcp::tool(
    name = "media_control",
    description = "Control an MPRIS2 media player (`play`, `pause`, `play_pause`, `stop`, `next`, `previous`, `seek`, `set_shuffle`, `set_loop`).",
    annotations(
        title = "Control MPRIS2 Media Playback",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn media_control(
    AppState(state): AppState,
    Parameters(params): Parameters<MediaControlParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().require_mutation_allowed("media_control")?;
    let conn = state.dbus.session().await?;
    let players = discover_mpris_players(&conn).await?;
    if players.is_empty() {
        return Err(GnomeMcpError::NotFound(String::from(
            "no active MPRIS2 media players found on Session D-Bus",
        )));
    }

    let chosen = if let Some(q) = params
        .player
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ql = q.to_ascii_lowercase();
        players
            .iter()
            .find(|p| {
                p.bus_name.to_ascii_lowercase() == ql
                    || p.player_id.to_ascii_lowercase().contains(&ql)
                    || p.identity
                        .as_deref()
                        .is_some_and(|i| i.to_ascii_lowercase().contains(&ql))
            })
            .ok_or_else(|| GnomeMcpError::NotFound(format!("no MPRIS2 player matched '{q}'")))?
    } else {
        players
            .iter()
            .find(|p| p.playback_status == "Playing")
            .unwrap_or(&players[0])
    };

    let bus_name = chosen.bus_name.clone();
    let proxy = zbus::Proxy::new(
        &conn,
        bus_name.as_str(),
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .await?;

    let act = params.action.trim().to_ascii_lowercase();
    DbusHub::with_timeout("media_control", DEFAULT_DBUS_TIMEOUT, async {
        match act.as_str() {
            "play" => {
                proxy.call_method("Play", &()).await?;
            }
            "pause" => {
                proxy.call_method("Pause", &()).await?;
            }
            "play_pause" | "toggle" => {
                proxy.call_method("PlayPause", &()).await?;
            }
            "stop" => {
                proxy.call_method("Stop", &()).await?;
            }
            "next" => {
                proxy.call_method("Next", &()).await?;
            }
            "previous" | "prev" => {
                proxy.call_method("Previous", &()).await?;
            }
            "seek" => {
                let secs = params.seek_seconds.ok_or_else(|| {
                    GnomeMcpError::InvalidParams(String::from(
                        "`seek_seconds` is required when `action` is 'seek'",
                    ))
                })?;
                #[allow(clippy::cast_possible_truncation)]
                let offset_us = (secs * 1_000_000.0).round() as i64;
                proxy.call_method("Seek", &(offset_us,)).await?;
            }
            "set_shuffle" => {
                let shuf = params.shuffle.ok_or_else(|| {
                    GnomeMcpError::InvalidParams(String::from(
                        "`shuffle` boolean is required for 'set_shuffle'",
                    ))
                })?;
                proxy.set_property("Shuffle", shuf).await?;
            }
            "set_loop" => {
                let lp = params.loop_status.as_deref().ok_or_else(|| {
                    GnomeMcpError::InvalidParams(String::from(
                        "`loop_status` ('None', 'Track', or 'Playlist') is required for 'set_loop'",
                    ))
                })?;
                proxy.set_property("LoopStatus", lp).await?;
            }
            other => {
                return Err(GnomeMcpError::InvalidParams(format!(
                    "unsupported media action '{other}'"
                )));
            }
        }
        Ok(())
    })
    .await?;

    Ok(Json(serde_json::json!({
        "player": bus_name,
        "action": act,
        "ok": true,
    })))
}

async fn discover_mpris_players(conn: &zbus::Connection) -> GnomeMcpResult<Vec<MediaPlayerInfo>> {
    let fdo = zbus::fdo::DBusProxy::new(conn).await?;
    let names = fdo.list_names().await?;
    let mut mpris_buses: Vec<String> = names
        .into_iter()
        .map(|n| n.to_string())
        .filter(|s| s.starts_with(MPRIS_PREFIX))
        .collect();
    mpris_buses.sort();

    let mut players = Vec::with_capacity(mpris_buses.len());
    for bus_name in mpris_buses {
        let player_id = bus_name.trim_start_matches(MPRIS_PREFIX).to_string();
        let identity = if let Ok(root) = zbus::Proxy::new(
            conn,
            bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2",
        )
        .await
        {
            root.get_property::<String>("Identity").await.ok()
        } else {
            None
        };

        let Ok(p_proxy) = zbus::Proxy::new(
            conn,
            bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await
        else {
            continue;
        };

        let playback_status = p_proxy
            .get_property::<String>("PlaybackStatus")
            .await
            .unwrap_or_else(|_| String::from("Unknown"));
        let position_microseconds = p_proxy.get_property::<i64>("Position").await.ok();
        let shuffle = p_proxy.get_property::<bool>("Shuffle").await.ok();
        let loop_status = p_proxy.get_property::<String>("LoopStatus").await.ok();

        let (mut title, mut album, mut art_url, mut length_microseconds) = (None, None, None, None);
        let mut artists = Vec::new();
        if let Ok(meta) = p_proxy
            .get_property::<HashMap<String, OwnedVariant>>("Metadata")
            .await
        {
            title = dict_string(&meta, "xesam:title");
            album = dict_string(&meta, "xesam:album");
            art_url = dict_string(&meta, "mpris:artUrl");
            length_microseconds = dict_u64(&meta, "mpris:length")
                .or_else(|| dict_i32(&meta, "mpris:length").and_then(|v| u64::try_from(v).ok()));
            if let Some(raw_artists) = meta.get("xesam:artist")
                && let Ok(list) = Vec::<String>::try_from(raw_artists.clone())
            {
                artists = list;
            }
        }

        players.push(MediaPlayerInfo {
            bus_name,
            player_id,
            identity,
            playback_status,
            title,
            artists,
            album,
            art_url,
            length_microseconds,
            position_microseconds,
            shuffle,
            loop_status,
        });
    }
    Ok(players)
}

fn sanitize_wpctl_target(target: Option<&str>) -> GnomeMcpResult<String> {
    let t = target.unwrap_or("@DEFAULT_AUDIO_SINK@").trim();
    if t == "@DEFAULT_AUDIO_SINK@"
        || t == "@DEFAULT_AUDIO_SOURCE@"
        || (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
    {
        Ok(t.to_string())
    } else {
        Err(GnomeMcpError::InvalidParams(format!(
            "invalid audio target '{t}'; pass a numeric node ID, '@DEFAULT_AUDIO_SINK@', or '@DEFAULT_AUDIO_SOURCE@'"
        )))
    }
}

async fn run_wpctl(args: &[&str]) -> GnomeMcpResult<String> {
    let out = tokio::process::Command::new("wpctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "wireplumber (wpctl)",
            detail: e.to_string(),
        })?;
    if !out.status.success() {
        return Err(GnomeMcpError::Internal(format!(
            "wpctl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn read_wpctl_get_volume(target: &str) -> GnomeMcpResult<String> {
    Ok(run_wpctl(&["get-volume", target]).await?.trim().to_string())
}

async fn read_wpctl_state() -> GnomeMcpResult<AudioRoutingState> {
    let raw = run_wpctl(&["status"]).await?;
    Ok(parse_wpctl_status(&raw))
}

/// Pure parser turning `wpctl status` tree output into structured sinks, sources, and streams.
#[must_use]
pub fn parse_wpctl_status(raw: &str) -> AudioRoutingState {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Sinks,
        Sources,
        Streams,
    }

    let mut in_audio = false;
    let mut section = Section::None;
    let mut sinks = Vec::new();
    let mut sources = Vec::new();
    let mut streams = Vec::new();

    for line in raw.lines() {
        let trimmed_root = line.trim();
        if trimmed_root == "Audio" {
            in_audio = true;
            section = Section::None;
            continue;
        }
        if trimmed_root == "Video" || trimmed_root == "Settings" {
            in_audio = false;
            section = Section::None;
            continue;
        }
        if !in_audio {
            continue;
        }

        // Strip ASCII/Unicode tree drawing characters (`├`, `│`, `─`, `└`).
        let cleaned = line
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '├' | '│' | '─' | '└'))
            .trim();
        if cleaned.is_empty() {
            continue;
        }

        if cleaned.starts_with("Sinks:") {
            section = Section::Sinks;
            continue;
        } else if cleaned.starts_with("Sources:") {
            section = Section::Sources;
            continue;
        } else if cleaned.starts_with("Streams:") {
            section = Section::Streams;
            continue;
        } else if cleaned.ends_with(':') {
            section = Section::None;
            continue;
        }

        if section == Section::None {
            continue;
        }

        if let Some(node) = parse_wpctl_node_line(cleaned) {
            match section {
                Section::Sinks => sinks.push(node),
                Section::Sources => sources.push(node),
                Section::Streams => {
                    // Skip low-level PipeWire port link lines (`output_FL > ...`, `input_MONO < ...`).
                    if !node.name.contains(" > ")
                        && !node.name.contains(" < ")
                        && !node.name.starts_with("monitor_")
                    {
                        streams.push(node);
                    }
                }
                Section::None => {}
            }
        }
    }

    AudioRoutingState {
        sinks,
        sources,
        streams,
    }
}

fn parse_wpctl_node_line(cleaned: &str) -> Option<AudioNodeInfo> {
    let (is_default, rest) = cleaned
        .strip_prefix('*')
        .map_or((false, cleaned), |r| (true, r.trim_start()));

    let dot_idx = rest.find('.')?;
    let id: u32 = rest[..dot_idx].trim().parse().ok()?;
    let after_dot = rest[dot_idx + 1..].trim();

    let muted = after_dot.contains("[MUTED]");
    let (name_part, volume_percent) = after_dot.rfind("[vol:").map_or_else(
        || (after_dot.to_string(), None),
        |vol_idx| {
            let name = after_dot[..vol_idx].trim().to_string();
            let vol_tail = &after_dot[vol_idx + 5..];
            let num_str: String = vol_tail
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            let vol_pct = num_str.parse::<f64>().ok().map(|v| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let pct = (v * 100.0).round() as u32;
                pct
            });
            (name, vol_pct)
        },
    );

    Some(AudioNodeInfo {
        id,
        name: name_part,
        is_default,
        volume_percent,
        muted,
    })
}

#[derive(Debug, Default)]
pub struct AudioMediaDomain;

impl DomainModule for AudioMediaDomain {
    fn id(&self) -> &'static str {
        "audio_media"
    }

    fn description(&self) -> &'static str {
        "PipeWire/WirePlumber audio device routing and MPRIS2 media player controls"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((audio_get_state_tool_attr(), audio_get_state))
            .with_route((audio_set_volume_tool_attr(), audio_set_volume))
            .with_route((audio_set_mute_tool_attr(), audio_set_mute))
            .with_route((
                audio_set_default_device_tool_attr(),
                audio_set_default_device,
            ))
            .with_route((media_list_players_tool_attr(), media_list_players))
            .with_route((media_control_tool_attr(), media_control))
    }

    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        vec![
            Resource::new(AUDIO_ROUTING_URI, "gnome_audio_routing")
                .with_title("GNOME PipeWire Audio Routing")
                .with_description(
                    "Active audio output sinks, microphone sources, and per-app streams.",
                )
                .with_mime_type("application/json"),
        ]
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        _state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        if uri != AUDIO_ROUTING_URI {
            return None;
        }
        Some(Box::pin(async move {
            let routing = read_wpctl_state().await?;
            let body = serde_json::to_string_pretty(&routing)
                .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
            Ok(ReadResourceResult::new(vec![
                ResourceContents::text(body, AUDIO_ROUTING_URI).with_mime_type("application/json"),
            ]))
        }))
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
            if let Ok(routing) = read_wpctl_state().await {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Ready,
                    detail: format!(
                        "WirePlumber ready ({} sinks, {} sources) & MPRIS2 Session D-Bus ready",
                        routing.sinks.len(),
                        routing.sources.len()
                    ),
                    remediation: None,
                }
            } else {
                DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Degraded,
                    detail: String::from("`wpctl` unavailable; MPRIS2 remains available"),
                    remediation: Some(String::from(
                        "Install wireplumber for PipeWire audio control",
                    )),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_wpctl_status_tree() {
        let sample = "\
PipeWire 'pipewire-0' [1.2.6]
Audio
 ├─ Devices:
 │      42. Built-in Audio                      [alsa]
 ├─ Sinks:
 │  *   51. Built-in Audio Analog Stereo        [vol: 0.65]
 │      78. Wireless Headset                    [vol: 0.40 MUTED] [MUTED]
 ├─ Sources:
 │  *   52. Built-in Microphone                 [vol: 1.00]
 └─ Streams:
        91. Amberol
";
        let parsed = parse_wpctl_status(sample);
        assert_eq!(parsed.sinks.len(), 2);
        assert_eq!(parsed.sinks[0].id, 51);
        assert!(parsed.sinks[0].is_default);
        assert_eq!(parsed.sinks[0].volume_percent, Some(65));
        assert!(!parsed.sinks[0].muted);

        assert_eq!(parsed.sinks[1].id, 78);
        assert!(parsed.sinks[1].muted);

        assert_eq!(parsed.sources.len(), 1);
        assert_eq!(parsed.sources[0].id, 52);
        assert_eq!(parsed.streams.len(), 1);
        assert_eq!(parsed.streams[0].id, 91);
    }
}
