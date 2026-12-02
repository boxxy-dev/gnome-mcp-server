//! Wayland-aware clipboard tools and namespace-sandboxed `oo7` GNOME Keyring tools.

use futures_util::future::BoxFuture;
use gnome_mcp_core::policy::{KEYRING_MANAGED_BY_ATTR, KEYRING_MANAGED_BY_VALUE};
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, SharedState,
};
use gnome_mcp_sys_utils::{SessionType, session_type};
use oo7::dbus::Service as SecretService;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipboardReadOutput {
    pub backend: String,
    pub text: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ClipboardWriteParams {
    /// UTF-8 text to place on the GNOME desktop clipboard.
    pub text: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipboardWriteOutput {
    pub backend: String,
    pub bytes_written: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct KeyringStoreParams {
    /// Human-readable label shown in GNOME Passwords and Keys (Seahorse).
    pub label: String,
    /// Secret value to store encrypted in the user's GNOME Keyring.
    pub secret: String,
    /// Structured key-value lookup attributes (e.g., `{"service": "staging-api", "account": "bot"}`).
    pub attributes: HashMap<String, String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct KeyringStoreOutput {
    pub label: String,
    pub attributes: HashMap<String, String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct KeyringQueryParams {
    /// Key-value attribute filter used to match secrets.
    pub attributes: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ManagedKeyringItemSummary {
    pub label: String,
    pub attributes: HashMap<String, String>,
    pub locked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct KeyringSecretOutput {
    pub label: String,
    pub secret: String,
    pub attributes: HashMap<String, String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct KeyringDeleteOutput {
    pub deleted_count: usize,
    pub deleted_labels: Vec<String>,
}

#[rmcp::tool(
    name = "clipboard_read",
    description = "Read current UTF-8 text from the GNOME desktop clipboard (via Shell Bridge on Wayland, with wl-paste/xclip fallback).",
    annotations(
        title = "Read Desktop Clipboard",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn clipboard_read(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<ClipboardReadOutput>> {
    if let Ok(proxy) = state.dbus.shell_bridge_proxy("clipboard_read").await {
        let text: String = DbusHub::with_timeout("clipboard_read", DEFAULT_DBUS_TIMEOUT, async {
            let reply = proxy
                .call_method("ReadClipboard", &("text/plain;charset=utf-8",))
                .await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;
        return Ok(Json(ClipboardReadOutput {
            backend: String::from("gnome-shell-bridge"),
            text,
        }));
    }

    match session_type() {
        SessionType::Wayland => {
            let out = tokio::process::Command::new("wl-paste")
                .arg("--no-newline")
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| GnomeMcpError::ServiceUnavailable {
                    service: "clipboard",
                    detail: format!(
                        "neither gnome-mcp-bridge@boxxy.dev nor `wl-paste` is available ({e})"
                    ),
                })?;
            Ok(Json(ClipboardReadOutput {
                backend: String::from("wl-paste"),
                text: String::from_utf8_lossy(&out.stdout).into_owned(),
            }))
        }
        SessionType::X11 => {
            let out = tokio::process::Command::new("xclip")
                .args(["-selection", "clipboard", "-o"])
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| GnomeMcpError::ServiceUnavailable {
                    service: "clipboard",
                    detail: format!("`xclip` not available ({e})"),
                })?;
            Ok(Json(ClipboardReadOutput {
                backend: String::from("xclip"),
                text: String::from_utf8_lossy(&out.stdout).into_owned(),
            }))
        }
        SessionType::Headless => Err(GnomeMcpError::ServiceUnavailable {
            service: "clipboard",
            detail: String::from("headless session has no active Wayland or X11 clipboard"),
        }),
    }
}

#[rmcp::tool(
    name = "clipboard_write",
    description = "Write UTF-8 text to the GNOME desktop clipboard.",
    annotations(
        title = "Write Desktop Clipboard",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn clipboard_write(
    AppState(state): AppState,
    Parameters(params): Parameters<ClipboardWriteParams>,
) -> GnomeMcpResult<Json<ClipboardWriteOutput>> {
    state.policy().require_mutation_allowed("clipboard_write")?;
    let bytes_len = params.text.len();

    if let Ok(proxy) = state.dbus.shell_bridge_proxy("clipboard_write").await {
        DbusHub::with_timeout("clipboard_write", DEFAULT_DBUS_TIMEOUT, async {
            proxy
                .call_method("WriteClipboard", &(params.text.as_str(),))
                .await?;
            Ok(())
        })
        .await?;
        return Ok(Json(ClipboardWriteOutput {
            backend: String::from("gnome-shell-bridge"),
            bytes_written: bytes_len,
        }));
    }

    let (cmd, args): (&str, &[&str]) = match session_type() {
        SessionType::Wayland => ("wl-copy", &[]),
        SessionType::X11 => ("xclip", &["-selection", "clipboard"]),
        SessionType::Headless => {
            return Err(GnomeMcpError::ServiceUnavailable {
                service: "clipboard",
                detail: String::from("headless session has no active clipboard"),
            });
        }
    };

    let mut child = tokio::process::Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "clipboard",
            detail: format!("failed to spawn `{cmd}` ({e}); install `wl-clipboard` or enable gnome-mcp-bridge@boxxy.dev"),
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(params.text.as_bytes())
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
    }
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), child.wait()).await;

    Ok(Json(ClipboardWriteOutput {
        backend: cmd.to_string(),
        bytes_written: bytes_len,
    }))
}

#[rmcp::tool(
    name = "keyring_list_managed",
    description = "List metadata (labels and attributes, never plaintext secrets) for GNOME Keyring items managed by gnome-mcp-server.",
    annotations(
        title = "List Managed Keyring Items",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keyring_list_managed() -> GnomeMcpResult<Json<Vec<ManagedKeyringItemSummary>>> {
    let service = open_secret_service().await?;
    let collection = default_unlocked_collection(&service).await?;

    let mut filter = HashMap::new();
    filter.insert(KEYRING_MANAGED_BY_ATTR, KEYRING_MANAGED_BY_VALUE);
    let items = collection
        .search_items(&filter)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("keyring search failed: {e}")))?;

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let label = item.label().await.unwrap_or_default();
        let attributes = item.attributes().await.unwrap_or_default();
        let locked = item.is_locked().await.unwrap_or(false);
        out.push(ManagedKeyringItemSummary {
            label,
            attributes,
            locked,
        });
    }
    Ok(Json(out))
}

#[rmcp::tool(
    name = "keyring_store_secret",
    description = "Store an encrypted secret in GNOME Keyring tagged under the `managed_by = gnome-mcp-server` sandbox namespace.",
    annotations(
        title = "Store Secret in GNOME Keyring",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keyring_store_secret(
    AppState(state): AppState,
    Parameters(params): Parameters<KeyringStoreParams>,
) -> GnomeMcpResult<Json<KeyringStoreOutput>> {
    state
        .policy()
        .require_mutation_allowed("keyring_store_secret")?;
    let label = params.label.trim().to_string();
    if label.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`label` must not be empty",
        )));
    }
    let attrs = build_scoped_attributes(&params.attributes, true)?;

    let service = open_secret_service().await?;
    let collection = default_unlocked_collection(&service).await?;
    collection
        .create_item(&label, &attrs, params.secret.as_bytes(), true, None)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("failed to store keyring item: {e}")))?;

    Ok(Json(KeyringStoreOutput {
        label,
        attributes: attrs,
    }))
}

#[rmcp::tool(
    name = "keyring_get_secret",
    description = "Retrieve a secret from GNOME Keyring by attributes (scoped to `managed_by = gnome-mcp-server` by default).",
    annotations(
        title = "Retrieve Secret from GNOME Keyring",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keyring_get_secret(
    AppState(state): AppState,
    Parameters(params): Parameters<KeyringQueryParams>,
) -> GnomeMcpResult<Json<KeyringSecretOutput>> {
    let policy = state.policy();
    let enforce_scope = policy.config().security.keyring.strict_namespace
        && !policy.config().security.keyring.allow_unscoped_read;
    let attrs = build_scoped_attributes(&params.attributes, enforce_scope)?;

    let service = open_secret_service().await?;
    let collection = default_unlocked_collection(&service).await?;
    let items = collection
        .search_items(&attrs)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("keyring search failed: {e}")))?;

    let item = items.first().ok_or_else(|| {
        GnomeMcpError::NotFound(String::from("no matching secret found in keyring"))
    })?;
    if item.is_locked().await.unwrap_or(false) {
        item.unlock(None)
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("failed to unlock keyring item: {e}")))?;
    }
    let secret_bytes = item
        .secret()
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("failed to read secret bytes: {e}")))?;
    let label = item.label().await.unwrap_or_default();
    let attributes = item.attributes().await.unwrap_or_default();

    Ok(Json(KeyringSecretOutput {
        label,
        secret: String::from_utf8_lossy(&secret_bytes).into_owned(),
        attributes,
    }))
}

#[rmcp::tool(
    name = "keyring_delete_secret",
    description = "Delete matching secret(s) managed by gnome-mcp-server from GNOME Keyring.",
    annotations(
        title = "Delete Secret from GNOME Keyring",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn keyring_delete_secret(
    AppState(state): AppState,
    Parameters(params): Parameters<KeyringQueryParams>,
) -> GnomeMcpResult<Json<KeyringDeleteOutput>> {
    state
        .policy()
        .require_mutation_allowed("keyring_delete_secret")?;
    // Deletion ALWAYS enforces the `managed_by = gnome-mcp-server` attribute so agents can never
    // accidentally wipe third-party SSH, Chrome, or GNOME Online Accounts credentials.
    let attrs = build_scoped_attributes(&params.attributes, true)?;

    let service = open_secret_service().await?;
    let collection = default_unlocked_collection(&service).await?;
    let items = collection
        .search_items(&attrs)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("keyring search failed: {e}")))?;

    if items.is_empty() {
        return Err(GnomeMcpError::NotFound(String::from(
            "no matching managed secret found to delete",
        )));
    }

    let mut deleted_labels = Vec::with_capacity(items.len());
    for item in items {
        let label = item.label().await.unwrap_or_default();
        item.delete(None)
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("failed to delete '{label}': {e}")))?;
        deleted_labels.push(label);
    }

    Ok(Json(KeyringDeleteOutput {
        deleted_count: deleted_labels.len(),
        deleted_labels,
    }))
}

fn build_scoped_attributes(
    user_attrs: &HashMap<String, String>,
    enforce_namespace: bool,
) -> GnomeMcpResult<HashMap<String, String>> {
    let mut cleaned: HashMap<String, String> = user_attrs
        .iter()
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();

    if cleaned.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`attributes` must contain at least one non-empty key-value pair",
        )));
    }
    if enforce_namespace {
        cleaned.insert(
            KEYRING_MANAGED_BY_ATTR.to_string(),
            KEYRING_MANAGED_BY_VALUE.to_string(),
        );
    }
    Ok(cleaned)
}

async fn open_secret_service() -> GnomeMcpResult<SecretService> {
    SecretService::new()
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "org.freedesktop.secrets",
            detail: e.to_string(),
        })
}

async fn default_unlocked_collection(
    service: &SecretService,
) -> GnomeMcpResult<oo7::dbus::Collection> {
    let collection =
        service
            .default_collection()
            .await
            .map_err(|e| GnomeMcpError::ServiceUnavailable {
                service: "gnome-keyring-default-collection",
                detail: e.to_string(),
            })?;
    if collection.is_locked().await.unwrap_or(false) {
        collection
            .unlock(None)
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("default keyring is locked: {e}")))?;
    }
    Ok(collection)
}

#[derive(Debug, Default)]
pub struct ClipboardKeyringDomain;

impl DomainModule for ClipboardKeyringDomain {
    fn id(&self) -> &'static str {
        "clipboard_keyring"
    }

    fn description(&self) -> &'static str {
        "Wayland/X11 clipboard read/write and namespace-sandboxed oo7 GNOME Keyring Secret Service"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((clipboard_read_tool_attr(), clipboard_read))
            .with_route((clipboard_write_tool_attr(), clipboard_write))
            .with_route((keyring_list_managed_tool_attr(), keyring_list_managed))
            .with_route((keyring_store_secret_tool_attr(), keyring_store_secret))
            .with_route((keyring_get_secret_tool_attr(), keyring_get_secret))
            .with_route((keyring_delete_secret_tool_attr(), keyring_delete_secret))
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
            let has_secrets = state
                .dbus
                .bus_is_available(&conn, "org.freedesktop.secrets")
                .await;
            let has_bridge = state.dbus.is_shell_bridge_active().await;

            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if has_secrets {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Degraded
                },
                detail: format!(
                    "SecretService={}, ClipboardBridge={}",
                    if has_secrets { "available" } else { "missing" },
                    if has_bridge {
                        "gnome-shell-bridge"
                    } else {
                        "cli-fallback (wl-clipboard/xclip)"
                    }
                ),
                remediation: (!has_secrets)
                    .then(|| String::from("Install and start gnome-keyring-daemon")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scoped_attributes_always_stamps_namespace_and_overrides_spoofing() {
        let mut user = HashMap::new();
        user.insert(String::from("service"), String::from("demo"));
        user.insert(
            String::from(KEYRING_MANAGED_BY_ATTR),
            String::from("spoofed-value"),
        );

        let scoped = build_scoped_attributes(&user, true).expect("valid");
        assert_eq!(
            scoped.get(KEYRING_MANAGED_BY_ATTR).map(String::as_str),
            Some(KEYRING_MANAGED_BY_VALUE)
        );
    }

    #[test]
    fn test_scoped_attributes_rejects_empty_filter() {
        let empty = HashMap::new();
        assert!(build_scoped_attributes(&empty, true).is_err());
    }
}
