# gnome-mcp-display

Operates GNOME display & power-display subsystems:
- **`org.gnome.Mutter.DisplayConfig`:** Reads physical monitors, active/preferred modes, refresh rates, supported fractional scales, VRR/HDR flags, logical monitor positions, transforms/orientations, and primary monitor status; safely applies monitor changes (`persistent = false` temporary verification by default).
- **Brightness:** Reads and sets screen backlight (`org.gnome.SettingsDaemon.Power.Screen`) and keyboard backlight (`Power.Keyboard`).
- **Night Light:** Reads and updates `org.gnome.settings-daemon.plugins.color` (`night-light-enabled`, `night-light-temperature`, `night-light-schedule-automatic`).
- **Idle/Sleep Inhibition:** Acquires and releases `org.gnome.SessionManager.Inhibit` cookies tracked in `SharedState.inhibit_cookies` so session disconnect cleans up every lease automatically.
