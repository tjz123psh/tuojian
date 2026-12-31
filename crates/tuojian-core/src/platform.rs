//! WM-agnostic capability traits for Linux Wayland desktops.
//!
//! Product logic and UI code must depend on capabilities declared here rather
//! than branching on compositor names (`is_niri` / `is_kde`). Each backend is
//! optional and degrades gracefully when unavailable.

use crate::capture::{self, CaptureError};
use crate::compositor::{self, Compositor, Window};
use crate::geom::Rect;
use crate::image::Rgb8;

/// Optional window enhancement capability (float / keep-above / exact sizing).
///
/// Absence is normal on plain Wayland compositors: callers treat `None`/`false`
/// as a supported degraded mode and never fall back to mutating the focused
/// window.
pub trait WindowControl: Send + Sync {
    /// Human-readable adapter label for diagnostics only.
    fn name(&self) -> &'static str;

    /// Whether compositor-assisted floating/sizing is active.
    fn supports_controls(&self) -> bool;

    /// Locates a just-mapped window owned by the current process.
    ///
    /// `app_id` and `title` should uniquely identify the window when a process
    /// owns multiple windows (for example viewer + pin + panel).
    fn own_window(&self, app_id: &str, title: &str) -> Option<Window>;

    /// Requests floating / keep-above for a specific owned window handle.
    fn float(&self, window: &Window) -> bool;

    /// Reads the window's logical size if supported synchronously.
    fn window_size(&self, window: &Window) -> Option<(i32, i32)>;

    /// Requests an exact logical size for a specific owned window handle.
    fn set_window_size(&self, window: &Window, width: i32, height: i32) -> bool;
}

/// Default adapter delegating to whichever compositor backend is detected in
/// the current session, or a silent no-op on unknown sessions.
struct ActiveWindowControl {
    compositor: Compositor,
}

impl WindowControl for ActiveWindowControl {
    fn name(&self) -> &'static str {
        match self.compositor {
            Compositor::Niri => "niri-ipc",
            Compositor::Kde => "kwin-script",
            Compositor::Unknown => "noop-wayland",
        }
    }

    fn supports_controls(&self) -> bool {
        self.compositor.controls_windows()
    }

    fn own_window(&self, app_id: &str, title: &str) -> Option<Window> {
        match self.compositor {
            Compositor::Niri => {
                if !app_id.trim().is_empty() {
                    compositor::niri::window_for_pid_and_app_id(std::process::id(), app_id)
                        .map(Window::Niri)
                } else {
                    compositor::own_window(title)
                }
            }
            Compositor::Kde => compositor::own_window(title),
            Compositor::Unknown => None,
        }
    }

    fn float(&self, window: &Window) -> bool {
        compositor::float(window)
    }

    fn window_size(&self, window: &Window) -> Option<(i32, i32)> {
        compositor::window_size(window)
    }

    fn set_window_size(&self, window: &Window, width: i32, height: i32) -> bool {
        compositor::set_window_size(window, width, height)
    }
}

/// Returns the active [`WindowControl`] adapter for the current session.
pub fn window_control() -> Box<dyn WindowControl> {
    Box::new(ActiveWindowControl {
        compositor: compositor::detect(),
    })
}

/// Best-effort float + exact size for a just-mapped window owned by this
/// process. Returns `false` cleanly on unsupported compositors or if the
/// target window cannot be uniquely matched.
pub fn float_and_size_own_window(app_id: &str, title: &str, width: i32, height: i32) -> bool {
    let ctl = window_control();
    if !ctl.supports_controls() {
        return false;
    }
    let Some(handle) = ctl.own_window(app_id, title) else {
        return false;
    };
    let floated = ctl.float(&handle);
    let sized = if width > 0 && height > 0 {
        ctl.set_window_size(&handle, width, height)
    } else {
        true
    };
    floated && sized
}

/// High-level capture mechanism detected from session environment and tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureCapability {
    /// wlroots screencopy protocol (shared by niri, Sway, Hyprland, River, ...).
    WlrScreencopy,
    /// KWin ScreenShot2 D-Bus raw-pixel pipe.
    KwinScreenShot2,
    /// External `grim` helper fallback.
    Grim,
    /// Standard XDG Desktop Portal fallback (planned for non-wlroots/non-KDE).
    XdgPortal,
}

impl CaptureCapability {
    pub fn label(self) -> &'static str {
        match self {
            Self::WlrScreencopy => "wlr-screencopy（协议探测）",
            Self::KwinScreenShot2 => "KWin ScreenShot2",
            Self::Grim => "grim",
            Self::XdgPortal => "xdg-desktop-portal（兜底预留）",
        }
    }
}

/// Reports the preferred capture capability for diagnostics without opening a
/// Wayland or D-Bus connection.
pub fn detect_capture_capability() -> CaptureCapability {
    match compositor::detect() {
        Compositor::Kde => CaptureCapability::KwinScreenShot2,
        Compositor::Niri => CaptureCapability::WlrScreencopy,
        Compositor::Unknown => {
            if std::env::var_os("SWAYSOCK").is_some()
                || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            {
                CaptureCapability::WlrScreencopy
            } else if crate::proc::which("grim").is_some() {
                CaptureCapability::Grim
            } else {
                CaptureCapability::XdgPortal
            }
        }
    }
}

/// Pluggable screen-capture backend interface.
pub trait CaptureBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capture_full(&self) -> Result<Rgb8, CaptureError>;
    fn capture_region(&self, rect: Rect) -> Result<Rgb8, CaptureError>;
}

/// Baseline backend backed by the existing `grim` helper.
pub struct GrimCaptureBackend;

impl CaptureBackend for GrimCaptureBackend {
    fn name(&self) -> &'static str {
        "grim"
    }

    fn capture_full(&self) -> Result<Rgb8, CaptureError> {
        capture::grab_full()
    }

    fn capture_region(&self, rect: Rect) -> Result<Rgb8, CaptureError> {
        capture::grab_region(rect)
    }
}

/// Returns the active capture backend for one-shot screen grabs.
///
/// Currently backed by `GrimCaptureBackend` on wlroots/general Wayland; native
/// `wlr-screencopy`, `KWin ScreenShot2` and `xdg-desktop-portal` adapters can
/// plug in behind this same trait without changing UI code.
pub fn active_capture_backend() -> Box<dyn CaptureBackend> {
    Box::new(GrimCaptureBackend)
}

/// Descriptor trait for shortcut registration adapters. CLI subcommands stay
/// first-class regardless of whether a desktop shortcut backend is available.
pub trait ShortcutProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn available(&self) -> bool;
    fn describe(&self) -> String;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_session_degrades_to_noop_window_control() {
        let _lock = compositor::test_env_lock();
        let saved_niri = std::env::var_os("NIRI_SOCKET");
        let saved_kde = std::env::var_os("KDE_FULL_SESSION");
        let saved_desk = std::env::var_os("XDG_CURRENT_DESKTOP");
        unsafe {
            std::env::remove_var("NIRI_SOCKET");
            std::env::remove_var("KDE_FULL_SESSION");
            std::env::remove_var("XDG_CURRENT_DESKTOP");
        }

        let ctl = window_control();
        assert!(!ctl.supports_controls());
        assert_eq!(ctl.name(), "noop-wayland");
        assert!(ctl.own_window("ai.tuojian.Test", "title").is_none());
        assert!(!float_and_size_own_window(
            "ai.tuojian.Test",
            "title",
            800,
            600
        ));

        if let Some(v) = saved_niri {
            unsafe { std::env::set_var("NIRI_SOCKET", v) };
        }
        if let Some(v) = saved_kde {
            unsafe { std::env::set_var("KDE_FULL_SESSION", v) };
        }
        if let Some(v) = saved_desk {
            unsafe { std::env::set_var("XDG_CURRENT_DESKTOP", v) };
        }
    }
}
