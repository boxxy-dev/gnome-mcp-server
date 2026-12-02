//! Shared duplex E2E harness connecting an `rmcp` client to a full `GnomeMcpServer`.

use gnome_mcp_core::{GnomeMcpServer, ServerConfig};
use gnome_mcp_server::build_default_server;
use rmcp::model::{ClientConfig, ProtocolVersion};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

#[derive(Clone, Default)]
pub struct RecordingClientHandler {
    pub tool_list_changed_count: Arc<AtomicUsize>,
    pub tool_list_notify: Arc<Notify>,
}

#[allow(clippy::unused_async_trait_impl)]
impl ClientHandler for RecordingClientHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.tool_list_changed_count.fetch_add(1, Ordering::SeqCst);
        self.tool_list_notify.notify_waiters();
    }
}

pub struct ConnectedHarness {
    pub server: GnomeMcpServer,
    pub client: RunningService<RoleClient, RecordingClientHandler>,
    pub client_handler: RecordingClientHandler,
    server_task: tokio::task::JoinHandle<()>,
}

impl ConnectedHarness {
    /// Spawns a real `GnomeMcpServer` and connects a stateful `rmcp` client over a duplex pipe.
    ///
    /// # Panics
    /// Panics if the in-memory duplex MCP handshake fails.
    pub async fn spawn(config_dir: PathBuf, config: ServerConfig) -> Self {
        let server = build_default_server(config_dir, config);
        let (srv_io, cli_io) = tokio::io::duplex(256 * 1024);
        let srv_clone = server.clone();
        let server_task = tokio::spawn(async move {
            if let Ok(running) = srv_clone.serve(srv_io).await {
                let _ = running.waiting().await;
            }
        });

        let client_handler = RecordingClientHandler::default();
        let client = client_handler
            .clone()
            .serve(cli_io)
            .await
            .expect("MCP duplex handshake should succeed");

        Self {
            server,
            client,
            client_handler,
            server_task,
        }
    }

    pub async fn shutdown(self) {
        let _ = self.client.cancel().await;
        self.server_task.abort();
        self.server.release_all_leases().await;
    }
}
