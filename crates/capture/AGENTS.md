# gnome-mcp-capture

Provides multimodal GNOME visual capture tools:
- **`capture_screenshot`:** Captures full screen (`CaptureScreenPng` via `gnome-mcp-bridge@boxxy.dev` with `org.gnome.Shell.Screenshot` and XDG Screenshot Portal fallbacks), interactive area, or an individual `Meta.Window` (`window_id` via `CaptureWindowPng`), saving the original PNG and optionally encoding a bounded, two-stage downscaled `WebP`/`PNG` `ContentBlock::Image` directly into the MCP tool reply for vision-capable LLMs.
- **`capture_pick_color`:** Interactive pixel color picker (`ashpd::desktop::Color::pick` with `org.gnome.Shell.Screenshot.PickColor` fallback) returning `#RRGGBB`, sRGB `0..255`, normalized `0.0..1.0` RGB, HSL, and perceptual **OKLCH** values.
