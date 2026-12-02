//! Ghostty/Boxxy-style `+action` CLI parser and headless diagnostics.

pub mod extension_cmd;

use clap::{CommandFactory, Parser, ValueEnum};
use clap_complete::Shell;
use clap_complete_nushell::Nushell;
use extension_cmd::{ExtensionSubcommand, run_extension_action};
use gnome_mcp_core::GnomeMcpServer;
use gnome_mcp_sys_utils::env::{ENV_SPECS, EnvSensitivity, mask_secret};
use gnome_mcp_sys_utils::{CliDevOverrides, get_config_dir};
use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
use rmcp::{ClientHandler, ServiceExt};
use std::path::PathBuf;

pub const GIT_HASH: &str = env!("GIT_HASH");

/// Command-line flags accepted when starting `gnome-mcp-server` or running `+actions`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Parser)]
#[command(
    name = "gnome-mcp-server",
    version,
    about = "Full-spectrum Model Context Protocol (MCP) server for the GNOME Desktop Environment.\n\n\
             Headless actions: +version | +doctor | +env | +tools [--json] | +extension <status|install|enable|disable|pack> | +call <tool> [json] | +completions <shell>"
)]
pub struct CliFlags {
    /// Override configuration root directory (`~/.config/gnome-mcp-server` by default).
    #[arg(long)]
    pub config_dir: Option<PathBuf>,

    /// Run in side-by-side isolated development mode (`~/.config/gnome-mcp-server-dev`).
    #[arg(long)]
    pub dev: bool,

    /// Run with an flock-coordinated ephemeral runtime config directory.
    #[arg(long)]
    pub ephemeral: bool,

    /// Optional instance slug for parallel isolated dev sessions.
    #[arg(long)]
    pub instance: Option<String>,

    /// Force global read-only mode (disables all mutating and destructive tools).
    #[arg(long)]
    pub read_only: bool,

    /// Emit structured MCP request/response traces to stderr.
    #[arg(long)]
    pub debug_rpc: bool,

    /// Emit JSON output for `+tools` or `+doctor`.
    #[arg(long)]
    pub json: bool,
}

impl CliFlags {
    #[must_use]
    pub fn to_dev_overrides(&self) -> CliDevOverrides {
        CliDevOverrides {
            config_dir: self.config_dir.clone(),
            dev: self.dev,
            ephemeral: self.ephemeral,
            instance: self.instance.clone(),
            read_only: self.read_only,
            debug_rpc: self.debug_rpc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionShell {
    Standard(Shell),
    Nushell,
}

impl CompletionShell {
    fn parse(raw: &str) -> Result<Self, String> {
        if raw.eq_ignore_ascii_case("nushell") || raw.eq_ignore_ascii_case("nu") {
            return Ok(Self::Nushell);
        }
        Shell::from_str(raw, true)
            .map(Self::Standard)
            .map_err(|_| format!("unsupported shell '{raw}'; expected bash, zsh, fish, or nushell"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlusAction {
    Version,
    Env,
    Doctor {
        json: bool,
    },
    Tools {
        json: bool,
    },
    Extension(ExtensionSubcommand),
    Call {
        tool_name: String,
        args_json: Option<String>,
    },
    Completions(CompletionShell),
}

#[derive(Debug, Clone)]
pub struct ParsedInvocation {
    pub flags: CliFlags,
    pub action: Option<PlusAction>,
}

/// Parses `std::env::args_os()`, extracting any leading `+action` before delegating options to `clap`.
///
/// # Errors
/// Returns a human-readable CLI usage error message on invalid `+action` arguments.
pub fn parse_cli_from_env() -> Result<ParsedInvocation, String> {
    let raw: Vec<String> = std::env::args().collect();
    parse_cli_args(&raw)
}

/// Testable slice parser for `gnome-mcp-server [+action] [options]`.
///
/// # Errors
/// Returns an error string on invalid `+action` syntax or unknown flags.
pub fn parse_cli_args(raw: &[String]) -> Result<ParsedInvocation, String> {
    let bin = raw
        .first()
        .cloned()
        .unwrap_or_else(|| String::from("gnome-mcp-server"));

    if let Some(first) = raw.get(1)
        && let Some(action_name) = first.strip_prefix('+')
    {
        return parse_plus_action(&bin, action_name, &raw[2..]);
    }

    let flags = CliFlags::try_parse_from(raw).map_err(|e| e.to_string())?;
    Ok(ParsedInvocation {
        flags,
        action: None,
    })
}

fn parse_plus_action(
    bin: &str,
    action_name: &str,
    tail: &[String],
) -> Result<ParsedInvocation, String> {
    match action_name {
        "version" => {
            let flags = parse_flags_only(bin, tail)?;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Version),
            })
        }
        "env" => {
            let flags = parse_flags_only(bin, tail)?;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Env),
            })
        }
        "doctor" => {
            let flags = parse_flags_only(bin, tail)?;
            let json = flags.json;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Doctor { json }),
            })
        }
        "tools" => {
            let flags = parse_flags_only(bin, tail)?;
            let json = flags.json;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Tools { json }),
            })
        }
        "extension" => {
            let sub_raw = tail.first().ok_or_else(|| {
                String::from(
                    "usage: gnome-mcp-server +extension <status|install|enable|disable|pack>",
                )
            })?;
            let sub = ExtensionSubcommand::parse(sub_raw).ok_or_else(|| {
                format!(
                    "unknown +extension subcommand '{sub_raw}'; expected status, install, enable, disable, or pack"
                )
            })?;
            let flags = parse_flags_only(bin, &tail[1..])?;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Extension(sub)),
            })
        }
        "call" => {
            let mut positional = Vec::new();
            let mut flag_tokens = Vec::new();
            let mut idx = 0;
            while idx < tail.len() {
                let tok = &tail[idx];
                if tok.starts_with("--") {
                    flag_tokens.push(tok.clone());
                    if matches!(tok.as_str(), "--config-dir" | "--instance") && idx + 1 < tail.len()
                    {
                        idx += 1;
                        flag_tokens.push(tail[idx].clone());
                    }
                } else {
                    positional.push(tok.clone());
                }
                idx += 1;
            }
            let tool_name = positional.first().cloned().ok_or_else(|| {
                String::from("usage: gnome-mcp-server +call <tool_name> [json_args]")
            })?;
            let args_json = positional.get(1).cloned();
            let flags = parse_flags_only(bin, &flag_tokens)?;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Call {
                    tool_name,
                    args_json,
                }),
            })
        }
        "completions" => {
            let shell_raw = tail.first().ok_or_else(|| {
                String::from("usage: gnome-mcp-server +completions <bash|zsh|fish|nushell>")
            })?;
            let shell = CompletionShell::parse(shell_raw)?;
            let flags = parse_flags_only(bin, &tail[1..])?;
            Ok(ParsedInvocation {
                flags,
                action: Some(PlusAction::Completions(shell)),
            })
        }
        other => Err(format!(
            "unknown +action '+{other}'; available: +version, +doctor, +env, +tools, +extension, +call, +completions"
        )),
    }
}

fn parse_flags_only(bin: &str, tail: &[String]) -> Result<CliFlags, String> {
    let mut argv = Vec::with_capacity(tail.len() + 1);
    argv.push(bin.to_string());
    argv.extend(tail.iter().cloned());
    CliFlags::try_parse_from(argv).map_err(|e| e.to_string())
}

/// Executes a headless `+action` that does NOT require constructing `GnomeMcpServer` (`+version`, `+env`, `+extension`, `+completions`).
///
/// Returns `Ok(true)` if handled, or `Ok(false)` if the action requires a `GnomeMcpServer` instance.
///
/// # Errors
/// Returns an error string if the action fails.
pub async fn run_early_action(action: &PlusAction) -> Result<bool, String> {
    match action {
        PlusAction::Version => {
            if GIT_HASH.is_empty() || GIT_HASH == "unknown" {
                println!("gnome-mcp-server {}", env!("CARGO_PKG_VERSION"));
            } else {
                println!("gnome-mcp-server {}+{GIT_HASH}", env!("CARGO_PKG_VERSION"));
            }
            println!("git-commit: {GIT_HASH}");
            println!("mcp-protocols: 2026-07-28, 2025-11-25");
            println!("rust-edition: 2024");
            Ok(true)
        }
        PlusAction::Env => {
            println!("Active config dir: {}", get_config_dir().display());
            println!();
            for spec in ENV_SPECS {
                let raw_val = std::env::var(spec.name).ok();
                let rendered = match (&raw_val, spec.sensitivity) {
                    (None, _) => format!("(unset, default: {})", spec.default_hint),
                    (Some(v), EnvSensitivity::Public) => format!("=\"{v}\""),
                    (Some(v), EnvSensitivity::Secret) => format!("={}", mask_secret(v)),
                };
                println!("{:<24} {} — {}", spec.name, rendered, spec.description);
            }
            Ok(true)
        }
        PlusAction::Extension(sub) => {
            run_extension_action(*sub).await?;
            Ok(true)
        }
        PlusAction::Completions(shell) => {
            let mut cmd = CliFlags::command();
            match shell {
                CompletionShell::Standard(std_shell) => {
                    clap_complete::generate(
                        *std_shell,
                        &mut cmd,
                        "gnome-mcp-server",
                        &mut std::io::stdout(),
                    );
                }
                CompletionShell::Nushell => {
                    clap_complete::generate(
                        Nushell,
                        &mut cmd,
                        "gnome-mcp-server",
                        &mut std::io::stdout(),
                    );
                }
            }
            Ok(true)
        }
        PlusAction::Doctor { .. } | PlusAction::Tools { .. } | PlusAction::Call { .. } => Ok(false),
    }
}

/// Executes `+doctor`, `+tools`, or `+call` against an initialized `GnomeMcpServer`.
///
/// # Errors
/// Returns an error string if invocation or serialization fails.
#[allow(clippy::too_many_lines)]
pub async fn run_server_action(action: &PlusAction, server: GnomeMcpServer) -> Result<(), String> {
    match action {
        PlusAction::Doctor { json } => {
            let state = server.state();
            let shell_ver = state.dbus.gnome_shell_version().await;
            let bridge_active = state.dbus.is_shell_bridge_active().await;
            let domains = server.check_all_domains().await;

            if *json {
                let payload = serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "git_commit": GIT_HASH,
                    "desktop": gnome_mcp_sys_utils::current_desktop(),
                    "session_type": gnome_mcp_sys_utils::session_type().as_str(),
                    "gnome_shell_version": shell_ver,
                    "shell_bridge_active": bridge_active,
                    "config_dir": state.config_dir,
                    "read_only": state.policy().is_read_only(),
                    "domains": domains,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                );
                return Ok(());
            }

            println!("GNOME MCP Server Doctor (v{})", env!("CARGO_PKG_VERSION"));
            println!("────────────────────────────────────────────────────────────────");
            println!(
                "Session       : {} ({})",
                gnome_mcp_sys_utils::current_desktop(),
                gnome_mcp_sys_utils::session_type().as_str()
            );
            println!(
                "GNOME Shell   : {}",
                shell_ver.as_deref().unwrap_or("not detected")
            );
            println!(
                "Shell Bridge  : {} ({})",
                if bridge_active {
                    "ACTIVE"
                } else {
                    "NOT ACTIVE"
                },
                gnome_mcp_sys_utils::shell_bridge_bus_name()
            );
            println!("Config Root   : {}", state.config_dir.display());
            println!("Read-Only Mode: {}", state.policy().is_read_only());
            println!("Active Tools  : {}", server.list_enabled_tools().len());
            println!("────────────────────────────────────────────────────────────────");
            for d in domains {
                println!(
                    "[{:<11}] {:<18} {}",
                    d.status.badge(),
                    d.domain_id,
                    d.detail
                );
                if let Some(rem) = d.remediation {
                    println!("              └─ Hint: {rem}");
                }
            }
            Ok(())
        }
        PlusAction::Tools { json } => {
            let tools = server.list_enabled_tools();
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&tools).map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            println!(
                "Registered Active MCP Tools ({}, read_only={}):",
                tools.len(),
                server.state().policy().is_read_only()
            );
            for t in &tools {
                let ro = t
                    .annotations
                    .as_ref()
                    .and_then(|a| a.read_only_hint)
                    .unwrap_or(false);
                let destr = t
                    .annotations
                    .as_ref()
                    .and_then(|a| a.destructive_hint)
                    .unwrap_or(false);
                let tag = if ro {
                    "RO"
                } else if destr {
                    "DESTRUCTIVE"
                } else {
                    "MUTATE"
                };
                println!(
                    "  • {:<30} [{:<11}] {}",
                    t.name,
                    tag,
                    t.description.as_deref().unwrap_or("")
                );
            }
            Ok(())
        }
        PlusAction::Call {
            tool_name,
            args_json,
        } => {
            let parsed_args = match args_json.as_deref() {
                None => None,
                Some(raw) => {
                    let v: serde_json::Value = serde_json::from_str(raw)
                        .map_err(|e| format!("invalid JSON tool arguments: {e}"))?;
                    let obj = v.as_object().cloned().ok_or_else(|| {
                        String::from("tool JSON arguments must be a JSON object `{...}`")
                    })?;
                    Some(obj)
                }
            };

            let (srv_io, cli_io) = tokio::io::duplex(256 * 1024);
            let srv_clone = server.clone();
            let srv_task = tokio::spawn(async move {
                if let Ok(running) = srv_clone.serve(srv_io).await {
                    let _ = running.waiting().await;
                }
            });

            let client = HeadlessCliClient
                .serve(cli_io)
                .await
                .map_err(|e| format!("failed to initialize local MCP client: {e}"))?;

            let mut req = CallToolRequestParams::new(tool_name.clone());
            if let Some(args) = parsed_args {
                req = req.with_arguments(args);
            }
            let result = client
                .call_tool(req)
                .await
                .map_err(|e| format!("MCP tools/call failed: {e}"))?;

            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
            );
            let _ = client.cancel().await;
            srv_task.abort();
            server.release_all_leases().await;
            Ok(())
        }
        _ => Ok(()),
    }
}

struct HeadlessCliClient;

impl ClientHandler for HeadlessCliClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_plus_actions() {
        let inv = parse_cli_args(&[
            "gnome-mcp-server".into(),
            "+doctor".into(),
            "--json".into(),
            "--dev".into(),
        ])
        .expect("parse +doctor");
        assert_eq!(inv.action, Some(PlusAction::Doctor { json: true }));
        assert!(inv.flags.dev);

        let call = parse_cli_args(&[
            "gnome-mcp-server".into(),
            "+call".into(),
            "system_overview".into(),
            "{}".into(),
        ])
        .expect("parse +call");
        assert!(matches!(call.action, Some(PlusAction::Call { .. })));

        let nu = parse_cli_args(&[
            "gnome-mcp-server".into(),
            "+completions".into(),
            "nushell".into(),
        ])
        .expect("parse +completions nushell");
        assert_eq!(
            nu.action,
            Some(PlusAction::Completions(CompletionShell::Nushell))
        );
    }
}
