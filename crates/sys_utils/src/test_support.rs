//! Test-only guard for isolating `GNOME_MCP_*` environment variables and CLI overrides.

use crate::{CliDevOverrides, configure_dev_options};

#[allow(clippy::struct_field_names)]
pub(crate) struct EnvStateGuard {
    prev_cfg: Option<String>,
    prev_dev: Option<String>,
    prev_eph: Option<String>,
    prev_inst: Option<String>,
    prev_xdg: Option<String>,
}

impl EnvStateGuard {
    pub(crate) fn new(cfg_dir: Option<&str>) -> Self {
        let prev_cfg = std::env::var("GNOME_MCP_CONFIG_DIR").ok();
        let prev_dev = std::env::var("GNOME_MCP_DEV").ok();
        let prev_eph = std::env::var("GNOME_MCP_EPHEMERAL").ok();
        let prev_inst = std::env::var("GNOME_MCP_INSTANCE").ok();
        let prev_xdg = std::env::var("XDG_CONFIG_HOME").ok();

        configure_dev_options(CliDevOverrides::default());

        // SAFETY: serialized via `#[serial(config_dir)]` in unit tests.
        unsafe {
            match cfg_dir {
                Some(v) => std::env::set_var("GNOME_MCP_CONFIG_DIR", v),
                None => std::env::remove_var("GNOME_MCP_CONFIG_DIR"),
            }
            std::env::remove_var("GNOME_MCP_DEV");
            std::env::remove_var("GNOME_MCP_EPHEMERAL");
            std::env::remove_var("GNOME_MCP_INSTANCE");
        }

        Self {
            prev_cfg,
            prev_dev,
            prev_eph,
            prev_inst,
            prev_xdg,
        }
    }
}

impl Drop for EnvStateGuard {
    fn drop(&mut self) {
        configure_dev_options(CliDevOverrides::default());
        // SAFETY: serialized via `#[serial(config_dir)]` in unit tests.
        unsafe {
            restore("GNOME_MCP_CONFIG_DIR", self.prev_cfg.as_deref());
            restore("GNOME_MCP_DEV", self.prev_dev.as_deref());
            restore("GNOME_MCP_EPHEMERAL", self.prev_eph.as_deref());
            restore("GNOME_MCP_INSTANCE", self.prev_inst.as_deref());
            restore("XDG_CONFIG_HOME", self.prev_xdg.as_deref());
        }
    }
}

unsafe fn restore(key: &str, val: Option<&str>) {
    match val {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
}
