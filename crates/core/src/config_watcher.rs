//! Debounced filesystem watcher for `<config_dir>/config.toml` hot-reloading.

use crate::config::{CONFIG_FILE_NAME, ServerConfig};
use crate::server::GnomeMcpServer;
use notify::RecursiveMode;
use notify_debouncer_mini::{
    DebounceEventResult, DebouncedEventBatch, DebouncedEventKind, new_debouncer,
};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

/// Spawns a background `notify-debouncer-mini` watcher (`500ms` settle window) on `config_dir`.
///
/// Whenever `config.toml` settles on disk, reloads `ServerConfig` and calls
/// `GnomeMcpServer::apply_config()`, pushing `notifications/tools/list_changed` to live MCP peers.
pub fn spawn_config_watcher(config_dir: PathBuf, server: GnomeMcpServer) {
    let (tx, mut rx) = mpsc::unbounded_channel();

    let Ok(mut debouncer) = new_debouncer(
        Duration::from_millis(500),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                let touched_config = events.iter().any(|ev| {
                    matches!(ev.kind, DebouncedEventKind::Any)
                        && ev.path.file_name().is_some_and(|n| n == CONFIG_FILE_NAME)
                });
                if touched_config {
                    let _ = tx.send(());
                }
            }
            Ok(DebouncedEventBatch::Rescan) => {
                let _ = tx.send(());
            }
            Ok(_) | Err(_) => {}
        },
    ) else {
        return;
    };

    let _ = std::fs::create_dir_all(&config_dir);
    if debouncer
        .watcher()
        .watch(&config_dir, RecursiveMode::NonRecursive)
        .is_err()
    {
        return;
    }

    tokio::spawn(async move {
        // Keep `debouncer` alive inside the async task so the kernel inotify watch persists.
        let _keep_alive = debouncer;
        while rx.recv().await.is_some() {
            match ServerConfig::load_from_dir(&config_dir) {
                Ok(cfg) => {
                    log::info!("Hot-reloaded {CONFIG_FILE_NAME} successfully");
                    server.apply_config(cfg).await;
                }
                Err(err) => {
                    log::warn!("Ignoring invalid {CONFIG_FILE_NAME} edit during hot-reload: {err}");
                }
            }
        }
    });
}
