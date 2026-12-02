//! GNOME LocalSearch/Tracker3, Shell `SearchProvider2` federation, XDG Trash, and GTK Bookmarks.

use futures_util::future::BoxFuture;
use gio::prelude::*;
use gnome_mcp_core::dbus::dict_string;
use gnome_mcp_core::{
    AppState, DomainHealth, DomainModule, GnomeMcpError, GnomeMcpResult, GnomeMcpServer,
    HealthStatus, SharedState,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use zbus::OwnedVariant;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct IndexedSearchParams {
    /// Full-text or filename search query for GNOME `LocalSearch` / Tracker3.
    pub query: String,
    /// Maximum results (`1..=100`, default `25`).
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IndexedSearchHit {
    pub uri: String,
    pub snippet: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct IndexedSearchOutput {
    pub engine: String,
    pub count: usize,
    pub hits: Vec<IndexedSearchHit>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ShellProviderSearchParams {
    /// Search terms sent to GNOME Shell `org.gnome.Shell.SearchProvider2` providers (e.g., `["128", "*", "64"]` for Calculator or `["tokyo"]` for Clocks).
    pub terms: Vec<String>,
    /// Optional substring filter on desktop ID (e.g., `"Calculator"`, `"Clocks"`, `"Characters"`, `"Nautilus"`).
    pub provider_filter: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ShellSearchResultItem {
    pub provider_desktop_id: String,
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TrashItemInfo {
    pub trash_uri: String,
    pub display_name: String,
    pub original_path: Option<String>,
    pub deletion_date: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct TrashMoveParams {
    /// Absolute local path to move safely to the GNOME XDG Trash (`trash:///`).
    pub path: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct TrashRestoreParams {
    /// Either the `trash_uri` (`"trash:///..."`) or exact `display_name` from `trash_list`.
    pub target: String,
    /// Overwrite destination if a file now exists at the original path (`false` by default).
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct GtkBookmarkEntry {
    pub uri: String,
    pub path: Option<String>,
    pub label: Option<String>,
}

#[rmcp::tool(
    name = "search_files_indexed",
    description = "Query GNOME LocalSearch / Tracker3 for instant indexed full-text document and filename matches.",
    annotations(
        title = "Search Indexed Desktop Files (LocalSearch / Tracker3)",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn search_files_indexed(
    Parameters(params): Parameters<IndexedSearchParams>,
) -> GnomeMcpResult<Json<IndexedSearchOutput>> {
    let q = params.query.trim().to_string();
    if q.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`query` must not be empty",
        )));
    }
    let limit = params.limit.unwrap_or(25).clamp(1, 100);
    let limit_str = limit.to_string();

    // GNOME 47+ renamed `tracker3` CLI to `localsearch`; try `localsearch` first, then `tracker3`.
    for bin in ["localsearch", "tracker3"] {
        if let Ok(out) = tokio::process::Command::new(bin)
            .args(["search", "--disable-color", "-l", &limit_str, &q])
            .stdin(Stdio::null())
            .output()
            .await
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let hits = parse_tracker_cli_output(&text, limit);
            return Ok(Json(IndexedSearchOutput {
                engine: bin.to_string(),
                count: hits.len(),
                hits,
            }));
        }
    }

    Err(GnomeMcpError::ServiceUnavailable {
        service: "localsearch / tracker3",
        detail: String::from("neither `localsearch` nor `tracker3` CLI is installed in PATH"),
    })
}

#[rmcp::tool(
    name = "search_shell_providers",
    description = "Query installed GNOME Shell SearchProvider2 services (Calculator, Clocks, Characters, Contacts, Settings, Files) over D-Bus.",
    annotations(
        title = "Query GNOME Shell Search Providers",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn search_shell_providers(
    AppState(state): AppState,
    Parameters(params): Parameters<ShellProviderSearchParams>,
) -> GnomeMcpResult<Json<Vec<ShellSearchResultItem>>> {
    let terms: Vec<String> = params
        .terms
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`terms` must contain at least one non-empty search token",
        )));
    }

    let filter = params
        .provider_filter
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let providers = tokio::task::spawn_blocking(discover_search_provider_manifests)
        .await
        .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    let conn = state.dbus.session().await?;
    let mut all_results = Vec::new();

    for manifest in providers {
        if let Some(f) = filter.as_deref()
            && !manifest.desktop_id.to_ascii_lowercase().contains(f)
            && !manifest.bus_name.to_ascii_lowercase().contains(f)
        {
            continue;
        }
        // Only query providers that are running or D-Bus activatable, with a tight 2s timeout per provider.
        let terms_ref: Vec<&str> = terms.iter().map(String::as_str).collect();
        let fut = async {
            let proxy = zbus::Proxy::new(
                &conn,
                manifest.bus_name.as_str(),
                manifest.object_path.as_str(),
                "org.gnome.Shell.SearchProvider2",
            )
            .await
            .ok()?;
            let reply = proxy
                .call_method("GetInitialResultSet", &(terms_ref,))
                .await
                .ok()?;
            let ids: Vec<String> = reply.body().deserialize().ok()?;
            if ids.is_empty() {
                return Some(Vec::new());
            }
            let capped_ids: Vec<&str> = ids.iter().take(8).map(String::as_str).collect();
            let meta_reply = proxy
                .call_method("GetResultMetas", &(capped_ids,))
                .await
                .ok()?;
            let metas: Vec<HashMap<String, OwnedVariant>> = meta_reply.body().deserialize().ok()?;
            let items: Vec<ShellSearchResultItem> = metas
                .into_iter()
                .map(|m| ShellSearchResultItem {
                    provider_desktop_id: manifest.desktop_id.clone(),
                    id: dict_string(&m, "id").unwrap_or_default(),
                    name: dict_string(&m, "name").unwrap_or_default(),
                    description: dict_string(&m, "description"),
                })
                .collect();
            Some(items)
        };

        if let Ok(Some(items)) = tokio::time::timeout(std::time::Duration::from_secs(2), fut).await
        {
            all_results.extend(items);
        }
    }

    Ok(Json(all_results))
}

#[rmcp::tool(
    name = "trash_list",
    description = "List files and folders currently in the GNOME XDG Trash (`trash:///`) with their original paths and deletion timestamps.",
    annotations(
        title = "List Items in GNOME Trash",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn trash_list() -> GnomeMcpResult<Json<Vec<TrashItemInfo>>> {
    let items = tokio::task::spawn_blocking(list_trash_sync)
        .await
        .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;
    Ok(Json(items))
}

#[rmcp::tool(
    name = "trash_move_item",
    description = "Safely move a file or folder to the GNOME XDG Trash (`gio::File::trash`) so it can be restored later.",
    annotations(
        title = "Move File or Folder to Trash",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn trash_move_item(
    AppState(state): AppState,
    Parameters(params): Parameters<TrashMoveParams>,
) -> GnomeMcpResult<Json<TrashMoveOutput>> {
    state.policy().require_mutation_allowed("trash_move_item")?;
    let p = PathBuf::from(params.path.trim());
    if !p.is_absolute() {
        return Err(GnomeMcpError::InvalidParams(format!(
            "`path` must be absolute: '{}'",
            params.path
        )));
    }
    let display = p.display().to_string();
    tokio::task::spawn_blocking(move || -> GnomeMcpResult<()> {
        if !p.exists() {
            return Err(GnomeMcpError::NotFound(format!(
                "path does not exist: {}",
                p.display()
            )));
        }
        let gfile = gio::File::for_path(&p);
        gfile
            .trash(gio::Cancellable::NONE)
            .map_err(|e| GnomeMcpError::Internal(format!("failed to move to trash: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(TrashMoveOutput {
        trashed_path: display,
    }))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrashMoveOutput {
    pub trashed_path: String,
}

#[rmcp::tool(
    name = "trash_restore_item",
    description = "Restore an item from GNOME Trash (`trash:///`) back to its original filesystem path.",
    annotations(
        title = "Restore Item from GNOME Trash",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn trash_restore_item(
    AppState(state): AppState,
    Parameters(params): Parameters<TrashRestoreParams>,
) -> GnomeMcpResult<Json<TrashRestoreOutput>> {
    state
        .policy()
        .require_mutation_allowed("trash_restore_item")?;
    let restored = tokio::task::spawn_blocking(move || -> GnomeMcpResult<TrashRestoreOutput> {
        let items = list_trash_sync()?;
        let q = params.target.trim();
        let found = items
            .into_iter()
            .find(|i| i.trash_uri == q || i.display_name == q)
            .ok_or_else(|| GnomeMcpError::NotFound(format!("trash item '{q}' not found")))?;
        let orig = found.original_path.ok_or_else(|| {
            GnomeMcpError::Internal(format!(
                "trash item '{}' has no recorded original_path",
                found.display_name
            ))
        })?;
        let dest_path = PathBuf::from(&orig);
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        }
        let src_file = gio::File::for_uri(&found.trash_uri);
        let dst_file = gio::File::for_path(&dest_path);
        let flags = if params.overwrite {
            gio::FileCopyFlags::OVERWRITE
        } else {
            gio::FileCopyFlags::NONE
        };
        src_file
            .move_(&dst_file, flags, gio::Cancellable::NONE, None)
            .map_err(|e| GnomeMcpError::Internal(format!("failed to restore item: {e}")))?;

        Ok(TrashRestoreOutput {
            restored_to: orig,
            trash_uri: found.trash_uri,
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))??;

    Ok(Json(restored))
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrashRestoreOutput {
    pub trash_uri: String,
    pub restored_to: String,
}

#[rmcp::tool(
    name = "bookmarks_list_gtk",
    description = "List GNOME Files (Nautilus) / GTK sidebar bookmarks from ~/.config/gtk-3.0/bookmarks.",
    annotations(
        title = "List GTK / Nautilus Bookmarks",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn bookmarks_list_gtk() -> GnomeMcpResult<Json<Vec<GtkBookmarkEntry>>> {
    let entries = tokio::task::spawn_blocking(|| {
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
            .unwrap_or_else(std::env::temp_dir)
            .join("gtk-3.0")
            .join("bookmarks");
        let raw = std::fs::read_to_string(cfg).unwrap_or_default();
        parse_gtk_bookmarks(&raw)
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;

    Ok(Json(entries))
}

#[derive(Debug, Clone)]
struct SearchProviderManifest {
    desktop_id: String,
    bus_name: String,
    object_path: String,
}

fn discover_search_provider_manifests() -> Vec<SearchProviderManifest> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/gnome-shell/search-providers"),
        PathBuf::from("/usr/local/share/gnome-shell/search-providers"),
        PathBuf::from("/var/lib/flatpak/exports/share/gnome-shell/search-providers"),
    ];
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".local/share/gnome-shell/search-providers"));
        dirs.push(home.join(".local/share/flatpak/exports/share/gnome-shell/search-providers"));
    }
    if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
        for part in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
            dirs.push(Path::new(part).join("gnome-shell/search-providers"));
        }
    }

    let mut seen_buses = HashMap::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("ini") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let kf = glib::KeyFile::new();
            if kf.load_from_data(&raw, glib::KeyFileFlags::NONE).is_err() {
                continue;
            }
            let group = "Shell Search Provider";
            let Ok(desktop_id) = kf.string(group, "DesktopId") else {
                continue;
            };
            let Ok(bus_name) = kf.string(group, "BusName") else {
                continue;
            };
            let Ok(object_path) = kf.string(group, "ObjectPath") else {
                continue;
            };
            seen_buses
                .entry(bus_name.to_string())
                .or_insert_with(|| SearchProviderManifest {
                    desktop_id: desktop_id.to_string(),
                    bus_name: bus_name.to_string(),
                    object_path: object_path.to_string(),
                });
        }
    }
    let mut list: Vec<SearchProviderManifest> = seen_buses.into_values().collect();
    list.sort_by(|a, b| a.desktop_id.cmp(&b.desktop_id));
    list
}

fn list_trash_sync() -> GnomeMcpResult<Vec<TrashItemInfo>> {
    let root = gio::File::for_uri("trash:///");
    let enumerator = root
        .enumerate_children(
            "standard::name,standard::display-name,trash::orig-path,trash::deletion-date",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .map_err(|e| GnomeMcpError::Internal(format!("failed to enumerate trash:///: {e}")))?;

    let mut out = Vec::new();
    for info in enumerator.flatten() {
        let child = root.child(info.name());
        let orig = info
            .attribute_byte_string("trash::orig-path")
            .map(|s| s.to_string());
        let del_date = info
            .attribute_string("trash::deletion-date")
            .map(|s| s.to_string());
        out.push(TrashItemInfo {
            trash_uri: child.uri().to_string(),
            display_name: info.display_name().to_string(),
            original_path: orig,
            deletion_date: del_date,
        });
    }
    Ok(out)
}

#[must_use]
pub fn parse_tracker_cli_output(raw: &str, limit: usize) -> Vec<IndexedSearchHit> {
    let mut hits: Vec<IndexedSearchHit> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Results:") {
            continue;
        }
        if trimmed.starts_with("file://")
            || trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
        {
            if hits.len() >= limit {
                break;
            }
            hits.push(IndexedSearchHit {
                uri: trimmed.to_string(),
                snippet: None,
            });
        } else if let Some(last) = hits.last_mut()
            && last.snippet.is_none()
        {
            last.snippet = Some(trimmed.to_string());
        }
    }
    hits
}

#[must_use]
pub fn parse_gtk_bookmarks(raw: &str) -> Vec<GtkBookmarkEntry> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| {
            let (uri, label) = match line.split_once(' ') {
                Some((u, lbl)) => (u.trim().to_string(), Some(lbl.trim().to_string())),
                None => (line.to_string(), None),
            };
            let path = url::Url::parse(&uri)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .map(|p| p.display().to_string());
            GtkBookmarkEntry { uri, path, label }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct SearchDomain;

impl DomainModule for SearchDomain {
    fn id(&self) -> &'static str {
        "search"
    }

    fn description(&self) -> &'static str {
        "LocalSearch/Tracker3 indexed search, GNOME Shell SearchProvider2 federation, XDG Trash, and GTK bookmarks"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((search_files_indexed_tool_attr(), search_files_indexed))
            .with_route((search_shell_providers_tool_attr(), search_shell_providers))
            .with_route((trash_list_tool_attr(), trash_list))
            .with_route((trash_move_item_tool_attr(), trash_move_item))
            .with_route((trash_restore_item_tool_attr(), trash_restore_item))
            .with_route((bookmarks_list_gtk_tool_attr(), bookmarks_list_gtk))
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
            let providers_count =
                tokio::task::spawn_blocking(|| discover_search_provider_manifests().len())
                    .await
                    .unwrap_or(0);
            let has_localsearch = tokio::process::Command::new("localsearch")
                .arg("--version")
                .stdin(Stdio::null())
                .output()
                .await
                .is_ok_and(|o| o.status.success())
                || tokio::process::Command::new("tracker3")
                    .arg("--version")
                    .stdin(Stdio::null())
                    .output()
                    .await
                    .is_ok_and(|o| o.status.success());

            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: HealthStatus::Ready,
                detail: format!(
                    "IndexedSearch={}, ShellSearchProviders={providers_count}, Trash=ready",
                    if has_localsearch {
                        "ready"
                    } else {
                        "unavailable"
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
    fn test_parse_gtk_bookmarks() {
        let raw = "file:///tmp/synthetic-alpha Alpha Folder\nfile:///tmp/synthetic-beta\n";
        let parsed = parse_gtk_bookmarks(raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].label.as_deref(), Some("Alpha Folder"));
        assert_eq!(parsed[0].path.as_deref(), Some("/tmp/synthetic-alpha"));
        assert_eq!(parsed[1].label, None);
    }

    #[test]
    fn test_parse_tracker_cli_output() {
        let raw =
            "Results:\n  file:///tmp/notes.md\n    matching snippet line\n  file:///tmp/spec.pdf\n";
        let hits = parse_tracker_cli_output(raw, 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].uri, "file:///tmp/notes.md");
        assert_eq!(hits[0].snippet.as_deref(), Some("matching snippet line"));
    }
}
