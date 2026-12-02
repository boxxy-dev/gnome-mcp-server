//! GNOME `.desktop` application discovery, launching, Nautilus reveal, MIME handlers, and autostart.

use futures_util::future::BoxFuture;
use gio::prelude::*;
use gnome_mcp_core::{
    AppState, DEFAULT_DBUS_TIMEOUT, DbusHub, DomainHealth, DomainModule, GnomeMcpError,
    GnomeMcpResult, GnomeMcpServer, HealthStatus, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppSearchParams {
    /// Case-insensitive query matched against app name, `.desktop` ID, executable, description, or MIME types.
    #[serde(default)]
    pub query: String,
    /// Include hidden / `NoDisplay=true` desktop entries.
    #[serde(default)]
    pub include_hidden: bool,
    /// Maximum number of applications to return (1..=200, default 40).
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct AppSummary {
    pub desktop_id: String,
    pub name: String,
    pub description: Option<String>,
    pub executable: String,
    pub commandline: Option<String>,
    pub should_show: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AppSearchOutput {
    pub count: usize,
    pub apps: Vec<AppSummary>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppInspectParams {
    /// Desktop ID (e.g., `"org.gnome.Nautilus.desktop"` or `"org.gnome.Nautilus"`).
    pub desktop_id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AppDetailOutput {
    pub desktop_id: String,
    pub name: String,
    pub display_name: String,
    pub description: Option<String>,
    pub executable: String,
    pub commandline: Option<String>,
    pub supported_types: Vec<String>,
    pub should_show: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppLaunchParams {
    /// Desktop ID (e.g., `"org.gnome.Calculator.desktop"`), display name, or binary name.
    pub app: String,
    /// Optional list of file paths or URIs passed to the application on launch.
    #[serde(default)]
    pub uris: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AppLaunchOutput {
    pub launched_desktop_id: String,
    pub name: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct OpenUriParams {
    /// Absolute local file path or URI (`https://...`, `file:///...`, `mailto:...`).
    pub target: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct OpenUriOutput {
    pub opened_uri: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RevealInFilesParams {
    /// Absolute file or directory paths to reveal and highlight in GNOME Files (Nautilus).
    pub paths: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RevealInFilesOutput {
    pub revealed_uris: Vec<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MimeHandlerParams {
    /// MIME type or URI scheme (e.g., `"application/pdf"`, `"x-scheme-handler/https"`).
    pub content_type: String,
    /// Optional `.desktop` ID to set as the new default handler. Omit to query read-only.
    pub set_default_desktop_id: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MimeHandlerOutput {
    pub content_type: String,
    pub default_desktop_id: Option<String>,
    pub default_name: Option<String>,
    pub recommended_desktop_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct AutostartEntry {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub enabled: bool,
    pub file_path: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AutostartSetParams {
    /// Desktop filename stem or ID (e.g., `"syncthing"` -> `~/.config/autostart/syncthing.desktop`).
    pub id: String,
    /// Display name when creating/updating an autostart entry.
    pub name: Option<String>,
    /// Command line when creating/updating an autostart entry.
    pub exec: Option<String>,
    /// Enable (`Hidden=false`) or disable (`Hidden=true`) this autostart entry, or `remove = true` to delete.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Delete the `~/.config/autostart/<id>.desktop` file completely.
    #[serde(default)]
    pub remove: bool,
}

const fn default_true() -> bool {
    true
}

#[rmcp::tool(
    name = "app_search",
    description = "Search installed GNOME desktop applications (native, Flatpak, Nix) by name, desktop ID, executable, description, or MIME type.",
    annotations(
        title = "Search Installed Applications",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_search(
    Parameters(params): Parameters<AppSearchParams>,
) -> GnomeMcpResult<Json<AppSearchOutput>> {
    let out = tokio::task::spawn_blocking(move || {
        let q = params.query.trim().to_ascii_lowercase();
        let limit = params.limit.unwrap_or(40).clamp(1, 200);
        let mut scored: Vec<(u8, AppSummary)> = Vec::new();

        for app in gio::AppInfo::all() {
            let should_show = app.should_show();
            if !params.include_hidden && !should_show {
                continue;
            }
            let desktop_id = app.id().map_or_default(|s| s.to_string());
            let name = app.name().to_string();
            let description = app.description().map(|s| s.to_string());
            let executable = app.executable().map_or_default(|p| p.display().to_string());
            let commandline = app.commandline().map(|p| p.display().to_string());

            let rank = if q.is_empty() {
                10
            } else {
                let name_l = name.to_ascii_lowercase();
                let id_l = desktop_l(&desktop_id);
                let exec_l = executable.to_ascii_lowercase();
                let desc_l = description
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if name_l == q || id_l == q || id_l.trim_end_matches(".desktop") == q {
                    0
                } else if name_l.starts_with(&q) || id_l.contains(&q) {
                    1
                } else if name_l.contains(&q) || exec_l.contains(&q) {
                    2
                } else if desc_l.contains(&q)
                    || app
                        .supported_types()
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&q))
                {
                    3
                } else {
                    continue;
                }
            };

            scored.push((
                rank,
                AppSummary {
                    desktop_id,
                    name,
                    description,
                    executable,
                    commandline,
                    should_show,
                },
            ));
        }

        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored.truncate(limit);
        let apps: Vec<AppSummary> = scored.into_iter().map(|(_, a)| a).collect();
        AppSearchOutput {
            count: apps.len(),
            apps,
        }
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "app_inspect",
    description = "Inspect detailed `.desktop` metadata and supported MIME types for an installed application.",
    annotations(
        title = "Inspect Application",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_inspect(
    Parameters(params): Parameters<AppInspectParams>,
) -> GnomeMcpResult<Json<AppDetailOutput>> {
    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<AppDetailOutput> {
        let app = find_app_info(&params.desktop_id)?;
        Ok(AppDetailOutput {
            desktop_id: app.id().map_or_default(|s| s.to_string()),
            name: app.name().to_string(),
            display_name: app.display_name().to_string(),
            description: app.description().map(|s| s.to_string()),
            executable: app.executable().map_or_default(|p| p.display().to_string()),
            commandline: app.commandline().map(|p| p.display().to_string()),
            supported_types: app
                .supported_types()
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
            should_show: app.should_show(),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "app_launch",
    description = "Launch an installed GNOME `.desktop` application by desktop ID or name, optionally passing file paths or URIs.",
    annotations(
        title = "Launch Application",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = true,
    )
)]
pub async fn app_launch(
    AppState(state): AppState,
    Parameters(params): Parameters<AppLaunchParams>,
) -> GnomeMcpResult<Json<AppLaunchOutput>> {
    state.policy().require_mutation_allowed("app_launch")?;

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<AppLaunchOutput> {
        let app = find_app_info(&params.app)?;
        let normalized_uris: Vec<String> = params
            .uris
            .iter()
            .map(|u| to_uri(u))
            .collect::<GnomeMcpResult<_>>()?;
        let uri_refs: Vec<&str> = normalized_uris.iter().map(String::as_str).collect();
        app.launch_uris(&uri_refs, gio::AppLaunchContext::NONE)
            .map_err(|e| {
                GnomeMcpError::Internal(format!("failed to launch '{}': {e}", params.app))
            })?;
        Ok(AppLaunchOutput {
            launched_desktop_id: app.id().map_or_default(|s| s.to_string()),
            name: app.name().to_string(),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "app_open_uri",
    description = "Open a local file path, folder, or URI (https://, mailto:, etc.) with the user's default GNOME application.",
    annotations(
        title = "Open File or URI",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = true,
    )
)]
pub async fn app_open_uri(
    AppState(state): AppState,
    Parameters(params): Parameters<OpenUriParams>,
) -> GnomeMcpResult<Json<OpenUriOutput>> {
    state.policy().require_mutation_allowed("app_open_uri")?;
    let uri = to_uri(&params.target)?;
    let uri_clone = uri.clone();
    tokio::task::spawn_blocking(move || {
        gio::AppInfo::launch_default_for_uri(&uri_clone, gio::AppLaunchContext::NONE)
            .map_err(|e| GnomeMcpError::Internal(format!("failed to open '{uri_clone}': {e}")))
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(OpenUriOutput { opened_uri: uri }))
}

#[rmcp::tool(
    name = "app_reveal_in_files",
    description = "Open GNOME Files (Nautilus) and highlight specific files or folders via org.freedesktop.FileManager1.",
    annotations(
        title = "Reveal Items in GNOME Files",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_reveal_in_files(
    AppState(state): AppState,
    Parameters(params): Parameters<RevealInFilesParams>,
) -> GnomeMcpResult<Json<RevealInFilesOutput>> {
    state
        .policy()
        .require_mutation_allowed("app_reveal_in_files")?;
    if params.paths.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`paths` must contain at least one absolute path",
        )));
    }
    let uris: Vec<String> = params
        .paths
        .iter()
        .map(|p| to_file_uri_existing(p))
        .collect::<GnomeMcpResult<_>>()?;

    let conn = state.dbus.session().await?;
    let uris_for_call = uris.clone();
    DbusHub::with_timeout("app_reveal_in_files", DEFAULT_DBUS_TIMEOUT, async move {
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1",
        )
        .await?;
        proxy.call_method("ShowItems", &(uris_for_call, "")).await?;
        Ok(())
    })
    .await?;

    Ok(Json(RevealInFilesOutput {
        revealed_uris: uris,
    }))
}

#[rmcp::tool(
    name = "app_mime_handler",
    description = "Inspect or update the default GNOME `.desktop` application handler for a MIME type or URI scheme.",
    annotations(
        title = "Get or Set Default MIME Handler",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_mime_handler(
    AppState(state): AppState,
    Parameters(params): Parameters<MimeHandlerParams>,
) -> GnomeMcpResult<Json<MimeHandlerOutput>> {
    let ct = params.content_type.trim().to_string();
    if ct.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "content_type must not be empty",
        )));
    }
    if params.set_default_desktop_id.is_some() {
        state
            .policy()
            .require_mutation_allowed("app_mime_handler")?;
    }

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<MimeHandlerOutput> {
        if let Some(new_id) = params.set_default_desktop_id.as_deref() {
            let app = find_app_info(new_id)?;
            app.set_as_default_for_type(&ct).map_err(|e| {
                GnomeMcpError::Internal(format!("failed to set default handler: {e}"))
            })?;
        }
        let default_app = gio::AppInfo::default_for_type(&ct, false);
        let recommended: Vec<String> = gio::AppInfo::recommended_for_type(&ct)
            .into_iter()
            .filter_map(|a| a.id().map(|s| s.to_string()))
            .collect();
        Ok(MimeHandlerOutput {
            content_type: ct,
            default_desktop_id: default_app
                .as_ref()
                .and_then(|a| a.id().map(|s| s.to_string())),
            default_name: default_app.as_ref().map(|a| a.name().to_string()),
            recommended_desktop_ids: recommended,
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "app_autostart_list",
    description = "List user XDG autostart `.desktop` entries in ~/.config/autostart.",
    annotations(
        title = "List Autostart Applications",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_autostart_list() -> GnomeMcpResult<Json<Vec<AutostartEntry>>> {
    let entries = tokio::task::spawn_blocking(|| list_autostart_in(&user_autostart_dir()))
        .await
        .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
    Ok(Json(entries))
}

#[rmcp::tool(
    name = "app_autostart_set",
    description = "Create, enable, disable, or remove a user XDG autostart `.desktop` entry.",
    annotations(
        title = "Manage Autostart Entry",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn app_autostart_set(
    AppState(state): AppState,
    Parameters(params): Parameters<AutostartSetParams>,
) -> GnomeMcpResult<Json<AutostartMutateOutput>> {
    state
        .policy()
        .require_mutation_allowed("app_autostart_set")?;
    let out =
        tokio::task::spawn_blocking(move || mutate_autostart_in(&user_autostart_dir(), &params))
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
    Ok(Json(out))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AutostartMutateOutput {
    pub desktop_id: String,
    pub status: String,
    pub file_path: String,
}

fn desktop_l(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn find_app_info(query: &str) -> GnomeMcpResult<gio::AppInfo> {
    let q = query.trim();
    if q.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "application query must not be empty",
        )));
    }
    let with_suffix = if q.ends_with(".desktop") {
        q.to_string()
    } else {
        format!("{q}.desktop")
    };
    let q_lower = q.to_ascii_lowercase();
    let suffix_lower = with_suffix.to_ascii_lowercase();

    let all = gio::AppInfo::all();
    if let Some(exact) = all.iter().find(|a| {
        a.id()
            .is_some_and(|id| id.eq_ignore_ascii_case(q) || id.eq_ignore_ascii_case(&with_suffix))
    }) {
        return Ok(exact.clone());
    }
    if let Some(by_name) = all.iter().find(|a| {
        a.name().to_ascii_lowercase() == q_lower
            || a.executable()
                .and_then(|p| p.file_name().map(|n| n.eq_ignore_ascii_case(q)))
                .unwrap_or(false)
    }) {
        return Ok(by_name.clone());
    }
    if let Some(fuzzy) = all.into_iter().find(|a| {
        a.id().is_some_and(|id| {
            id.to_ascii_lowercase()
                .contains(suffix_lower.trim_end_matches(".desktop"))
        }) || a.name().to_ascii_lowercase().contains(&q_lower)
    }) {
        return Ok(fuzzy);
    }

    Err(GnomeMcpError::NotFound(format!(
        "no installed .desktop application matched '{q}'"
    )))
}

fn to_uri(raw: &str) -> GnomeMcpResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "target path or URI must not be empty",
        )));
    }
    if trimmed.contains("://") || trimmed.starts_with("mailto:") {
        return Ok(trimmed.to_string());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(GnomeMcpError::InvalidParams(format!(
            "local path '{trimmed}' must be absolute or a valid URI"
        )));
    }
    url::Url::from_file_path(path)
        .map(url::Url::into)
        .map_err(|()| GnomeMcpError::InvalidParams(format!("invalid path: '{trimmed}'")))
}

fn to_file_uri_existing(raw: &str) -> GnomeMcpResult<String> {
    let trimmed = raw.strip_prefix("file://").unwrap_or_else(|| raw.trim());
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(GnomeMcpError::InvalidParams(format!(
            "path '{trimmed}' must be absolute"
        )));
    }
    if !path.exists() {
        return Err(GnomeMcpError::NotFound(format!(
            "path does not exist: {}",
            path.display()
        )));
    }
    url::Url::from_file_path(path)
        .map(url::Url::into)
        .map_err(|()| GnomeMcpError::InvalidParams(format!("invalid path: '{trimmed}'")))
}

fn user_autostart_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(std::env::temp_dir)
        .join("autostart")
}

fn sanitize_desktop_filename(id: &str) -> GnomeMcpResult<String> {
    let stem = id.trim().trim_end_matches(".desktop");
    if stem.is_empty()
        || stem.contains('/')
        || stem.contains('\\')
        || stem.contains("..")
        || !stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(GnomeMcpError::InvalidParams(format!(
            "invalid desktop entry ID '{id}'"
        )));
    }
    Ok(format!("{stem}.desktop"))
}

fn list_autostart_in(dir: &Path) -> GnomeMcpResult<Vec<AutostartEntry>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
    for item in rd.flatten() {
        let path = item.path();
        if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut name = String::new();
        let mut exec = String::new();
        let mut hidden = false;
        let mut autostart_enabled = true;
        for line in raw.lines().map(str::trim) {
            if let Some(v) = line.strip_prefix("Name=") {
                name = v.to_string();
            } else if let Some(v) = line.strip_prefix("Exec=") {
                exec = v.to_string();
            } else if let Some(v) = line.strip_prefix("Hidden=") {
                hidden = v.eq_ignore_ascii_case("true");
            } else if let Some(v) = line.strip_prefix("X-GNOME-Autostart-enabled=") {
                autostart_enabled = !v.eq_ignore_ascii_case("false");
            }
        }
        entries.push(AutostartEntry {
            desktop_id: item.file_name().to_string_lossy().into_owned(),
            name,
            exec,
            enabled: !hidden && autostart_enabled,
            file_path: path.display().to_string(),
        });
    }
    entries.sort_by(|a, b| a.desktop_id.cmp(&b.desktop_id));
    Ok(entries)
}

fn mutate_autostart_in(
    dir: &Path,
    params: &AutostartSetParams,
) -> GnomeMcpResult<AutostartMutateOutput> {
    let filename = sanitize_desktop_filename(&params.id)?;
    let path = dir.join(&filename);

    if params.remove {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        return Ok(AutostartMutateOutput {
            desktop_id: filename,
            status: String::from("removed"),
            file_path: path.display().to_string(),
        });
    }

    std::fs::create_dir_all(dir).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
    let existing = list_autostart_in(dir)?
        .into_iter()
        .find(|e| e.desktop_id == filename);

    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| existing.as_ref().map(|e| e.name.clone()))
        .unwrap_or_else(|| filename.trim_end_matches(".desktop").to_string());

    let exec = params
        .exec
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| existing.as_ref().map(|e| e.exec.clone()))
        .ok_or_else(|| {
            GnomeMcpError::InvalidParams(String::from(
                "`exec` is required when creating a new autostart entry",
            ))
        })?;

    if name.contains('\n') || exec.contains('\n') {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`name` and `exec` must not contain newlines",
        )));
    }

    let content = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nHidden={}\nX-GNOME-Autostart-enabled={}\n",
        !params.enabled, params.enabled
    );
    std::fs::write(&path, content).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    Ok(AutostartMutateOutput {
        desktop_id: filename,
        status: if params.enabled {
            String::from("enabled")
        } else {
            String::from("disabled")
        },
        file_path: path.display().to_string(),
    })
}

#[derive(Debug, Default)]
pub struct AppsDomain;

impl DomainModule for AppsDomain {
    fn id(&self) -> &'static str {
        "apps"
    }

    fn description(&self) -> &'static str {
        "Installed .desktop application search, launch, URI open, Nautilus reveal, MIME defaults, and autostart"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((app_search_tool_attr(), app_search))
            .with_route((app_inspect_tool_attr(), app_inspect))
            .with_route((app_launch_tool_attr(), app_launch))
            .with_route((app_open_uri_tool_attr(), app_open_uri))
            .with_route((app_reveal_in_files_tool_attr(), app_reveal_in_files))
            .with_route((app_mime_handler_tool_attr(), app_mime_handler))
            .with_route((app_autostart_list_tool_attr(), app_autostart_list))
            .with_route((app_autostart_set_tool_attr(), app_autostart_set))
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
            let count = tokio::task::spawn_blocking(|| gio::AppInfo::all().len())
                .await
                .unwrap_or(0);
            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: HealthStatus::Ready,
                detail: format!("Indexed {count} desktop application entries"),
                remediation: None,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_autostart_lifecycle_in_tempdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let created = mutate_autostart_in(
            dir.path(),
            &AutostartSetParams {
                id: String::from("synthetic-helper"),
                name: Some(String::from("Synthetic Helper")),
                exec: Some(String::from("/usr/bin/true")),
                enabled: true,
                remove: false,
            },
        )
        .expect("create");
        assert_eq!(created.desktop_id, "synthetic-helper.desktop");

        let listed = list_autostart_in(dir.path()).expect("list");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].enabled);

        let disabled = mutate_autostart_in(
            dir.path(),
            &AutostartSetParams {
                id: String::from("synthetic-helper"),
                name: None,
                exec: None,
                enabled: false,
                remove: false,
            },
        )
        .expect("disable");
        assert_eq!(disabled.status, "disabled");

        let _ = mutate_autostart_in(
            dir.path(),
            &AutostartSetParams {
                id: String::from("synthetic-helper"),
                name: None,
                exec: None,
                enabled: false,
                remove: true,
            },
        )
        .expect("remove");
        assert!(list_autostart_in(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn test_rejects_path_traversal_autostart_id() {
        assert!(sanitize_desktop_filename("../evil").is_err());
    }
}
