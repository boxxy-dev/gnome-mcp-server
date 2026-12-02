# gnome-mcp-a11y

Connects directly to GNOME's `org.a11y.Bus` AT-SPI2 Accessibility Bus over pure async `zbus`:
- **`a11y_inspect_window_tree`:** Walks `org.a11y.atspi.Accessible` / `Text` / `Component` / `Action` nodes up to a bounded semantic depth (`1..=30`, default `12`) and node budget, collapsing unnamed GTK4/Libadwaita layout wrapper boxes (`generic`, `group`, `panel`, `filler`, `scroll pane`, `viewport`) by default and hydrating unnamed text-bearing widgets from `org.a11y.atspi.Text` so LLMs reach actionable controls and labels directly.
- **`a11y_perform_action`:** Invokes accessible actions (`click`, `activate`, `press`, `toggle`), grabs focus (`Component.GrabFocus`), or sets editable text (`EditableText.SetTextContents`) on any AT-SPI2 node (`bus_name` + `object_path`).
- **`input_remote_desktop_action`:** Opt-in (`security.allow_remote_desktop_input = true`) Wayland pointer/keyboard input synthesis via `ashpd::desktop::remote_desktop::RemoteDesktop` (always requiring GNOME's interactive portal user consent dialog).
