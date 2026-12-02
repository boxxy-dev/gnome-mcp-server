//! Deterministic headless E2E workflow tests for `gnome-mcp-server`.

use gnome_mcp_core::ServerConfig;
use gnome_mcp_scenario_runner::ConnectedHarness;
use rmcp::model::{CallToolRequestParams, GetPromptRequestParams, ReadResourceRequestParams};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test]
async fn e2e_catalog_schema_and_boxxy_name_budget() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let harness = ConnectedHarness::spawn(tmp.path().to_path_buf(), ServerConfig::default()).await;

    let tools_res = harness
        .client
        .list_tools(None)
        .await
        .expect("tools/list must succeed");
    let tools = &tools_res.tools;

    // Default config exposes 65+ tools across all 13 GNOME domains (while keeping power/remote_desktop gated off).
    assert!(
        tools.len() >= 60,
        "expected >= 60 tools, got {}",
        tools.len()
    );

    // Deterministic alphabetical order preserves LLM KV prompt-prefix caching in boxxy-claw and opencode.
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "tools/list must be deterministically sorted");

    // Disabled-by-default high-impact security tools must NOT appear unless opted in.
    assert!(!names.contains(&"session_power_action"));
    assert!(!names.contains(&"input_remote_desktop_action"));

    // Headless GNOME Mail tools must be present with accurate annotations.
    for expected_mail_tool in [
        "mail_list_accounts",
        "mail_list_folders",
        "mail_list_messages",
        "mail_read_message",
        "mail_create_draft",
        "mail_send_message",
    ] {
        assert!(
            names.contains(&expected_mail_tool),
            "missing expected mail tool '{expected_mail_tool}'"
        );
    }
    let send_tool = tools
        .iter()
        .find(|t| t.name == "mail_send_message")
        .expect("mail_send_message");
    assert_eq!(
        send_tool
            .annotations
            .as_ref()
            .and_then(|a| a.destructive_hint),
        Some(true),
        "mail_send_message must set destructive_hint = true for user confirmation"
    );

    for tool in tools {
        // Stay comfortably under boxxy-mcp's 64-char `{server}__{tool}` limit.
        assert!(
            tool.name.len() <= 45,
            "tool name '{}' exceeds 45-char budget",
            tool.name
        );
        assert!(
            tool.description.as_deref().is_some_and(|d| !d.is_empty()),
            "tool '{}' must have a description",
            tool.name
        );
        assert!(
            tool.annotations.is_some(),
            "tool '{}' must declare explicit ToolAnnotations",
            tool.name
        );
        assert_eq!(
            tool.input_schema.get("type").and_then(|v| v.as_str()),
            Some("object"),
            "tool '{}' input_schema must have root type 'object'",
            tool.name
        );
    }

    harness.shutdown().await;
}

#[tokio::test]
async fn e2e_system_overview_call_and_resource_and_prompts() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp.path().to_path_buf();
    let harness = ConnectedHarness::spawn(cfg_path.clone(), ServerConfig::default()).await;

    // 1. Call `system_overview` tool over JSON-RPC.
    let call_res = harness
        .client
        .call_tool(CallToolRequestParams::new("system_overview"))
        .await
        .expect("call system_overview");
    assert_ne!(call_res.is_error, Some(true));
    let structured = call_res
        .structured_content
        .expect("Json<T> tool must populate SEP-2106 structured_content");
    assert_eq!(
        structured.get("config_dir").and_then(|v| v.as_str()),
        Some(cfg_path.to_string_lossy().as_ref())
    );

    // 2. List & read `gnome://system/overview` resource, and verify `gnome://mail/inbox` is advertised.
    let resources = harness
        .client
        .list_resources(None)
        .await
        .expect("resources/list");
    assert!(
        resources
            .resources
            .iter()
            .any(|r| r.uri == "gnome://system/overview")
    );
    assert!(
        resources
            .resources
            .iter()
            .any(|r| r.uri == "gnome://mail/inbox")
    );

    let read_res = harness
        .client
        .read_resource(ReadResourceRequestParams::new("gnome://system/overview"))
        .await
        .expect("resources/read");
    assert_eq!(read_res.contents.len(), 1);

    // 3. List & resolve `inspect-app-ui` and `summarize-recent-emails` prompts.
    let prompts = harness
        .client
        .list_prompts(None)
        .await
        .expect("prompts/list");
    assert_eq!(prompts.prompts.len(), 5);

    let mut prompt_args = serde_json::Map::new();
    prompt_args.insert(
        String::from("app_or_title"),
        serde_json::Value::String(String::from("org.gnome.Calculator")),
    );
    let prompt_res = harness
        .client
        .get_prompt(GetPromptRequestParams::new("inspect-app-ui").with_arguments(prompt_args))
        .await
        .expect("prompts/get");
    assert_eq!(prompt_res.messages.len(), 1);

    let email_prompt = harness
        .client
        .get_prompt(GetPromptRequestParams::new("summarize-recent-emails"))
        .await
        .expect("prompts/get summarize-recent-emails");
    assert_eq!(email_prompt.messages.len(), 1);

    harness.shutdown().await;
}

#[tokio::test]
async fn e2e_read_only_and_live_config_hot_reload_pushes_list_changed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let harness = ConnectedHarness::spawn(tmp.path().to_path_buf(), ServerConfig::default()).await;

    let initial_count = harness
        .client
        .list_tools(None)
        .await
        .expect("initial list")
        .tools
        .len();

    // Hot-apply read_only = true + disable `pim` domain.
    let mut updated = ServerConfig::default();
    updated.general.read_only = true;
    updated.domains.pim = false;

    let notified_fut = harness.client_handler.tool_list_notify.notified();
    harness.server.apply_config(updated).await;

    tokio::time::timeout(Duration::from_secs(2), notified_fut)
        .await
        .expect("client must receive notifications/tools/list_changed");
    assert_eq!(
        harness
            .client_handler
            .tool_list_changed_count
            .load(Ordering::SeqCst),
        1
    );

    let ro_tools = harness
        .client
        .list_tools(None)
        .await
        .expect("ro list")
        .tools;
    assert!(ro_tools.len() < initial_count);
    for tool in &ro_tools {
        let is_ro = tool
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint)
            .unwrap_or(false);
        assert!(
            is_ro,
            "mutating tool '{}' leaked into read-only catalog",
            tool.name
        );
        assert!(
            !tool.name.starts_with("calendar_") && !tool.name.starts_with("mail_"),
            "disabled pim domain tool '{}' leaked into catalog",
            tool.name
        );
    }

    harness.shutdown().await;
}
