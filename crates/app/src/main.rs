//! `gnome-mcp-server` binary entry point.

use gnome_mcp_cli::{parse_cli_from_env, run_early_action, run_server_action};
use gnome_mcp_core::{ServerConfig, spawn_config_watcher};
use gnome_mcp_server::build_default_server;
use gnome_mcp_sys_utils::{configure_dev_options, get_config_dir, prepare_dev_environment};
use rmcp::ServiceExt;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let invocation = match parse_cli_from_env() {
        Ok(inv) => inv,
        Err(msg) => {
            // Clap `--help` / `--version` outputs carry a trailing newline and aren't errors.
            if msg.starts_with("Full-spectrum")
                || msg.starts_with("Usage:")
                || msg.starts_with("gnome-mcp-server ")
            {
                print!("{msg}");
                return ExitCode::SUCCESS;
            }
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    configure_dev_options(invocation.flags.to_dev_overrides());
    init_stderr_logger(invocation.flags.debug_rpc);

    if let Err(err) = prepare_dev_environment() {
        eprintln!("Failed to prepare configuration directory: {err}");
        return ExitCode::FAILURE;
    }

    if let Some(action) = &invocation.action {
        match run_early_action(action).await {
            Ok(true) => return ExitCode::SUCCESS,
            Ok(false) => {}
            Err(err) => {
                eprintln!("Error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let config_dir = get_config_dir();
    let config = match ServerConfig::load_from_dir(&config_dir) {
        Ok(cfg) => cfg,
        Err(err) => {
            log::warn!("Falling back to default config ({err})");
            ServerConfig::default()
        }
    };

    let auto_install_ext = gnome_mcp_sys_utils::env::auto_extension_override()
        .unwrap_or(config.general.auto_install_extension);

    let server = build_default_server(config_dir.clone(), config);

    if let Some(action) = &invocation.action {
        return match run_server_action(action, server).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Error: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if auto_install_ext {
        tokio::spawn(gnome_mcp_cli::extension_cmd::auto_ensure_extension_on_startup());
    }

    spawn_config_watcher(config_dir, server.clone());

    let transport = rmcp::transport::io::stdio_pipes();
    let running = match server.clone().serve(transport).await {
        Ok(svc) => svc,
        Err(err) => {
            log::error!("MCP stdio handshake failed: {err}");
            server.release_all_leases().await;
            return ExitCode::FAILURE;
        }
    };

    tokio::select! {
        _ = running.waiting() => {}
        _ = tokio::signal::ctrl_c() => {
            log::info!("Received SIGINT, shutting down gnome-mcp-server");
        }
    }

    server.release_all_leases().await;
    ExitCode::SUCCESS
}

fn init_stderr_logger(debug_rpc: bool) {
    let default_filter = if debug_rpc {
        "warn,mcp-rpc=info"
    } else {
        "warn"
    };
    let env = env_logger::Env::default().default_filter_or(default_filter);
    // CRITICAL: In MCP stdio mode, stdout carries JSON-RPC frames exclusively.
    let _ = env_logger::Builder::from_env(env)
        .target(env_logger::Target::Stderr)
        .format_timestamp_millis()
        .try_init();
}
