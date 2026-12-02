# gnome-mcp-audio-media

Operates GNOME audio routing and media playback:
- **PipeWire / WirePlumber (`wpctl`):** Parses sinks, sources, and per-application audio streams (`audio_get_state` + `gnome://audio/routing` resource), sets absolute/relative volume (`audio_set_volume`), toggles mute (`audio_set_mute`), and switches default audio devices (`audio_set_default_device`).
- **MPRIS2 (`org.mpris.MediaPlayer2.*`):** Discovers all active media players on Session D-Bus (`media_list_players`), extracts track/artist/album/position metadata, and sends transport commands (`Play`, `Pause`, `PlayPause`, `Stop`, `Next`, `Previous`, `Seek`, `Shuffle`, `LoopStatus`).
