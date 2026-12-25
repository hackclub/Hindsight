//! macOS presence: the app you're in, and how long since the last input.
//!
//! The app comes from the window server's list of on-screen windows, which it orders front
//! to back and builds fresh on every call: the owner of the frontmost ordinary window (see
//! [`front::front`]). Not `NSWorkspace.frontmostApplication`: AppKit only updates that from
//! notifications handled on the main run loop, and the daemon has none, so it kept naming
//! whichever app was in front when presence started, for as long as the daemon ran
//! (active-win-pos-rs, which read it, has the same issue open).
//!
//! The owner's name and process id need no permission. Window titles would need Screen
//! Recording, and they're never read.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::event::CGEvent;
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::window::{
    create_description_from_array, create_window_list, kCGNullWindowID,
    kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
};

use super::front::{self, ListedWindow};
use super::{Pointer, Window};

#[derive(Default)]
pub struct Probe {
    /// The last front app's process and its executable, so `ps` only runs when another app
    /// comes to the front.
    exe: Option<(i64, Option<PathBuf>)>,
    pointer: Pointer,
    /// When [`Probe::mouse`] was last asked.
    asked: Option<Instant>,
    /// The time since the last key press has been seen to work, so it can be relied on.
    keys: bool,
}

impl Probe {
    pub async fn new() -> Self {
        Probe::default()
    }

    pub async fn window(&mut self) -> Window {
        let Some(w) = front::front(on_screen()) else {
            // Nothing on screen (locked, everything minimized), or no window server to ask.
            return Window::Nothing;
        };
        let exe = match &self.exe {
            Some((pid, exe)) if *pid == w.pid => exe.clone(),
            _ => {
                let exe = exe_path(w.pid);
                self.exe = Some((w.pid, exe.clone()));
                exe
            }
        };
        let names = front::app_names(w.owner, exe.as_deref());
        if names.is_empty() {
            Window::Nothing
        } else {
            Window::App { names, exe }
        }
    }

    /// Whether the input since this was last asked was the mouse (or trackpad), as far as can
    /// be told. macOS says how long ago any key was last pressed, never which. Until that has
    /// said so once (in case a future macOS keeps it from us, which would make all your typing
    /// look like the mouse), a pointer that moved decides, as on Windows.
    pub async fn mouse(&mut self) -> bool {
        let since = self.asked.replace(Instant::now()).map(|t| t.elapsed());
        let moved = self.pointer.moved(pointer());
        let key = since_last_key();
        // The two are asked a moment apart.
        if since.is_some_and(|since| key < since + Duration::from_millis(100)) {
            self.keys = true;
            return false;
        }
        self.keys || moved
    }

    pub async fn idle(&mut self) -> Option<Duration> {
        let idle = user_idle::UserIdle::get_time().ok()?;
        Some(Duration::from_millis(
            u64::try_from(idle.as_milliseconds()).ok()?,
        ))
    }
}

/// How long ago a key was last pressed, in this login session.
fn since_last_key() -> Duration {
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
    let secs = CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        CGEventType::KeyDown,
    );
    Duration::try_from_secs_f64(secs).unwrap_or(Duration::MAX)
}

/// Where the mouse pointer is. Needs no permission.
fn pointer() -> Option<(i32, i32)> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
    let at = CGEvent::new(source).ok()?.location();
    Some((at.x as i32, at.y as i32))
}

/// The on-screen windows, front to back. Each has a layer and an owner; alpha and the
/// owner's name may be missing. The dictionary keys are the names of CoreGraphics' key
/// constants, which are also their values.
fn on_screen() -> Vec<ListedWindow> {
    let Some(ids) = create_window_list(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return Vec::new();
    };
    let Some(windows) = create_description_from_array(ids) else {
        return Vec::new();
    };
    let key = CFString::from_static_string;
    let (layer, alpha, pid, owner) = (
        key("kCGWindowLayer"),
        key("kCGWindowAlpha"),
        key("kCGWindowOwnerPID"),
        key("kCGWindowOwnerName"),
    );
    windows
        .iter()
        .filter_map(|w| {
            let number = |k: &CFString| w.find(k)?.downcast::<CFNumber>();
            Some(ListedWindow {
                layer: number(&layer)?.to_i64()?,
                alpha: number(&alpha).and_then(|n| n.to_f64()).unwrap_or(1.0),
                pid: number(&pid)?.to_i64()?,
                owner: w
                    .find(&owner)
                    .and_then(|v| v.downcast::<CFString>())
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The executable a process runs, if `ps` says (it gives apps their full path).
fn exe_path(pid: i64) -> Option<PathBuf> {
    let out = Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    let path = path.trim_end_matches('\n');
    (out.status.success() && path.starts_with('/')).then(|| PathBuf::from(path))
}
