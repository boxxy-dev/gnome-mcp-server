//! Sandbox and graphical session detection.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

/// Graphical session type detected from environment variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionType {
    Wayland,
    X11,
    Headless,
}

impl SessionType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Headless => "headless",
        }
    }
}

/// Detects whether the current process is executing inside a Flatpak sandbox.
///
/// Checks `/.flatpak-info` and `FLATPAK_ID` directly so `GTK_USE_PORTAL=1` never
/// causes a false positive on native hosts.
#[must_use]
pub fn is_flatpak() -> bool {
    static IS_FLATPAK: OnceLock<bool> = OnceLock::new();
    *IS_FLATPAK.get_or_init(|| {
        Path::new("/.flatpak-info").exists()
            || std::env::var_os("FLATPAK_ID").is_some_and(|v| !v.is_empty())
    })
}

/// Detects the active graphical session protocol (`Wayland`, `X11`, or `Headless`).
#[must_use]
pub fn session_type() -> SessionType {
    if let Ok(xdg_type) = std::env::var("XDG_SESSION_TYPE") {
        if xdg_type.eq_ignore_ascii_case("wayland") {
            return SessionType::Wayland;
        }
        if xdg_type.eq_ignore_ascii_case("x11") {
            return SessionType::X11;
        }
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        return SessionType::Wayland;
    }
    if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        return SessionType::X11;
    }
    SessionType::Headless
}

/// Returns `XDG_CURRENT_DESKTOP` (e.g., `"GNOME"`, `"ubuntu:GNOME"`), or `"unknown"`.
#[must_use]
pub fn current_desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("unknown"))
}

/// Returns `true` when `XDG_CURRENT_DESKTOP` or `DESKTOP_SESSION` identifies a GNOME session.
#[must_use]
pub fn is_gnome_desktop() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|v| v.to_ascii_uppercase().contains("GNOME"))
        || std::env::var("DESKTOP_SESSION").is_ok_and(|v| v.to_ascii_lowercase().contains("gnome"))
}
