#![cfg_attr(not(test), forbid(unsafe_code))]
#![allow(clippy::redundant_pub_crate)]

//! Leaf-level system utilities for `gnome-mcp-server`.
//!
//! Contains zero D-Bus, GIO, or MCP SDK dependencies so every crate in the
//! workspace can depend on it cleanly.

mod config_dir;
pub mod dev_mode;
pub mod env;
pub mod image;
pub mod platform;

#[cfg(test)]
pub(crate) mod test_support;

pub use config_dir::{get_config_dir, get_stable_config_dir};
pub use dev_mode::{
    CliDevOverrides, DEVEL_SHELL_BRIDGE_BUS_NAME, STABLE_SHELL_BRIDGE_BUS_NAME,
    configure_dev_options, instance_id, is_dev_instance, is_ephemeral_mode,
    prepare_dev_environment, sanitize_instance_slug, shell_bridge_bus_name,
};
pub use image::{
    InlineImageFormat, InlineScreenshotOutput, SysImageError, encode_inline_screenshot,
    encode_rgba_inline,
};
pub use platform::{SessionType, current_desktop, is_flatpak, is_gnome_desktop, session_type};
