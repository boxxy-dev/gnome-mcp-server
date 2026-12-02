//! Built-in GNOME workflow MCP Prompts.

use rmcp::ErrorData;
use rmcp::model::{
    GetPromptRequestParams, GetPromptResult, Prompt, PromptArgument, PromptMessage, Role,
};

/// Returns all built-in GNOME desktop prompts advertised by `gnome-mcp-server`.
#[must_use]
pub fn builtin_prompts() -> Vec<Prompt> {
    vec![
        Prompt::new(
            "setup-workspace",
            Some("Arrange applications and windows across GNOME workspaces and monitors."),
            Some(vec![
                PromptArgument::new("workflow")
                    .with_description("Target workflow (e.g., 'rust-dev', 'writing', 'review').")
                    .with_required(true),
            ]),
        )
        .with_title("Setup GNOME Workspace"),
        Prompt::new(
            "focus-mode",
            Some("Toggle GNOME Do Not Disturb, power profile, Night Light, and media playback for deep work."),
            Some(vec![
                PromptArgument::new("enable")
                    .with_description("'true' to enter focus mode, 'false' to restore normal desktop state.")
                    .with_required(false),
            ]),
        )
        .with_title("Toggle GNOME Focus Mode"),
        Prompt::new(
            "diagnose-desktop-issue",
            Some("Inspect GNOME Shell extensions, display topology, PipeWire audio routing, and connectivity to diagnose desktop glitches."),
            Some(vec![
                PromptArgument::new("symptom")
                    .with_description("Short description of the desktop issue reported by the user.")
                    .with_required(false),
            ]),
        )
        .with_title("Diagnose GNOME Desktop Issue"),
        Prompt::new(
            "inspect-app-ui",
            Some("Capture a single-window screenshot and semantic AT-SPI2 widget tree to inspect or debug a GTK4/Libadwaita window."),
            Some(vec![
                PromptArgument::new("app_or_title")
                    .with_description("Application ID, WM class, or window title substring.")
                    .with_required(true),
            ]),
        )
        .with_title("Inspect GNOME App UI (Vision + AT-SPI2)"),
        Prompt::new(
            "summarize-recent-emails",
            Some("Summarize recent emails headlessly over IMAP (via GNOME Online Accounts or configured keyring accounts) grouped by urgency and topic."),
            Some(vec![
                PromptArgument::new("days_back")
                    .with_description("Lookback window in days (default: '7').")
                    .with_required(false),
                PromptArgument::new("account_id")
                    .with_description("Optional mail account ID or email address.")
                    .with_required(false),
            ]),
        )
        .with_title("Summarize Recent GNOME Emails"),
    ]
}

/// Resolves a prompt request into structured `GetPromptResult` messages.
///
/// # Errors
/// Returns `ErrorData::invalid_params` if the requested prompt name is unknown.
pub fn resolve_prompt(request: &GetPromptRequestParams) -> Result<GetPromptResult, ErrorData> {
    let args = request.arguments.as_ref();
    let get_str =
        |key: &str| -> Option<&str> { args.and_then(|m| m.get(key)).and_then(|v| v.as_str()) };

    match request.name.as_str() {
        "setup-workspace" => {
            let workflow = get_str("workflow").unwrap_or("coding");
            let text = format!(
                "Configure my GNOME desktop for the '{workflow}' workflow:\n\
                 1. Inspect connected displays with `display_get_topology` and open windows/workspaces with `window_list` and `workspace_list`.\n\
                 2. Check installed launchers via `app_search` if needed applications are not yet open.\n\
                 3. Launch missing applications (`app_launch`), organize windows across workspaces (`workspace_move_window`), and tile/snap them cleanly (`window_snap`).\n\
                 4. Summarize the final workspace layout."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                text,
            )]))
        }
        "focus-mode" => {
            let enable = get_str("enable").unwrap_or("true");
            let text = format!(
                "Set GNOME Focus Mode to `enable={enable}`:\n\
                 1. Set Do Not Disturb accordingly using `notification_dnd_set`.\n\
                 2. Check active media players with `media_list_players` and pause distracting playback if entering focus mode (`media_control`).\n\
                 3. Report the current notification, media, and idle-inhibit state."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                text,
            )]))
        }
        "diagnose-desktop-issue" => {
            let symptom = get_str("symptom").unwrap_or("general desktop health check");
            let text = format!(
                "Diagnose the following GNOME desktop symptom: \"{symptom}\".\n\
                 Run read-only inspections in parallel where possible:\n\
                 - `system_overview` for Shell version, session type, and bridge status.\n\
                 - `extension_list` to spot extensions in ERROR or OUT_OF_DATE states.\n\
                 - `display_get_topology` for monitor scales, refresh rates, and Night Light.\n\
                 - `audio_get_state` for muted or misrouted PipeWire sinks/sources.\n\
                 - `network_get_status` and `power_get_status` for connectivity and thermal/power profiles.\n\
                 Present a concise root-cause report before proposing any mutating changes."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                text,
            )]))
        }
        "inspect-app-ui" => {
            let target = get_str("app_or_title").unwrap_or("active window");
            let text = format!(
                "Inspect the UI of GNOME window matching \"{target}\":\n\
                 1. Call `window_list` to find its `id`, `wm_class`, and frame geometry.\n\
                 2. Call `capture_screenshot` with `mode=\"window\"`, `window_id=<id>`, and `return_image=true` to visually inspect its layout.\n\
                 3. Call `a11y_inspect_window_tree` for the target application to inspect accessible widget roles, labels, and bounds.\n\
                 4. Cross-reference the visual capture with the AT-SPI2 widget hierarchy."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                text,
            )]))
        }
        "summarize-recent-emails" => {
            let days = get_str("days_back").unwrap_or("7");
            let account_clause = get_str("account_id").map_or_else(
                || String::from("the default configured mail account"),
                |acct| format!("mail account `{acct}`"),
            );
            let text = format!(
                "Summarize my emails from the last {days} days using {account_clause} (headlessly, without launching any GUI email client):\n\
                 1. Call `mail_list_messages` with `days_back={days}` and `include_preview=true` (and `account_id` if specified). If no ready account is found, call `mail_list_accounts` to report any disabled or attention-needed GNOME Online Accounts.\n\
                 2. For high-priority, billing, security, failure, or personal messages whose snippet needs full context, call `mail_read_message` once passing all target `uids` in a single batch.\n\
                 3. Group the synopsis into Urgent / Action Required, Important Updates, Receipts, and Low-Priority / Newsletters."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                text,
            )]))
        }
        other => Err(ErrorData::invalid_params(
            format!("unknown prompt '{other}'"),
            None,
        )),
    }
}
