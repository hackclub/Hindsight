//! Linux presence. There is no one API for "how long since the last input" or "which app is
//! focused": X11 answers both for every desktop, but under Wayland each desktop has its own
//! way, and some have none.
//!
//! | Session        | Idle time                              | Focused app                          |
//! |----------------|----------------------------------------|--------------------------------------|
//! | X11            | XScreenSaver (GNOME: Mutter's monitor) | `_NET_ACTIVE_WINDOW`                 |
//! | GNOME, Wayland | Mutter's idle monitor over D-Bus       | GNOME Shell's introspection, which GNOME only allows after `gsettings set org.gnome.shell introspect true`; unknown until then |
//! | KDE, Wayland   | `ext-idle-notify-v1`, else `org_kde_kwin_idle` (before Plasma 5.27) | a small KWin script that reports focus changes over D-Bus |
//! | Hyprland       | `ext-idle-notify-v1`                   | Hyprland's IPC socket                |
//! | Sway           | `ext-idle-notify-v1`, else `org_kde_kwin_idle` (before 1.8) | Sway's IPC socket                    |
//! | other Wayland  | `ext-idle-notify-v1` or `org_kde_kwin_idle`, if offered | unknown                              |
//!
//! Under Wayland X11 is never asked: XWayland only sees X11 apps, so a native Wayland
//! terminal would look unfocused and its typing would not count as input.
//!
//! Every backend fails soft. A focused app that can't be read is [`Window::Unknown`] (any
//! input counts), an idle time that can't be read is `None` (nothing is recorded), and the
//! first failure in a row is logged once.

mod focus;
mod idle;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _};
use x11rb::rust_connection::{ReplyError, RustConnection};

use super::{Pointer, Window};

/// Longest wait for the desktop to answer one question, so a hung D-Bus service or socket
/// doesn't stop presence. X11 calls can't be given one (x11rb blocks until the server
/// answers); presence runs on its own thread so a stuck X server can't stop the local API.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// How long to wait before connecting again to a compositor or a session bus that went away.
const RECONNECT_AFTER: Duration = Duration::from_secs(10);

pub struct Probe {
    idle: idle::IdleSource,
    focus: focus::FocusSource,
    /// The X server to ask where the pointer is, in an X11 session. Under Wayland no program
    /// may know, so any input counts as typing there.
    x11: Option<X11>,
    pointer: Pointer,
}

impl Probe {
    pub async fn new() -> Self {
        let session = Session::from_env();
        let (idle_kind, focus_kind) = (session.idle_kind(), session.focus_kind());
        let bus = Bus::default();
        let idle = idle::IdleSource::new(idle_kind, &session, bus.clone());
        let focus = focus::FocusSource::new(focus_kind, &session, bus).await;
        tracing::info!(
            desktop = %session.desktop,
            wayland = session.wayland,
            idle = ?idle_kind,
            focus = ?focus_kind,
            "presence: linux desktop"
        );
        Probe {
            idle,
            focus,
            x11: (session.x11 && !session.wayland).then(X11::default),
            pointer: Pointer::default(),
        }
    }

    pub async fn idle(&mut self) -> Option<Duration> {
        self.idle.get().await
    }

    pub async fn window(&mut self) -> Window {
        self.focus.get().await
    }

    /// Whether the input since this was last asked was the mouse, as far as can be told: the
    /// pointer moved. A wheel turned without moving it looks like typing.
    pub async fn mouse(&mut self) -> bool {
        let at = self.x11.as_mut().and_then(|x| x.pointer().ok());
        self.pointer.moved(at)
    }
}

/// Where the idle time comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IdleKind {
    Mutter,
    WaylandNotify,
    X11,
    None,
}

/// Where the focused app comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusKind {
    X11,
    Hyprland,
    Sway,
    KWin,
    GnomeShell,
    None,
}

/// The desktop session the daemon runs in, from the environment it inherited.
#[derive(Debug, Default)]
pub(super) struct Session {
    /// A Wayland session. X11 answers can't be trusted then, even with XWayland running.
    pub wayland: bool,
    /// An X server to talk to (`DISPLAY`).
    pub x11: bool,
    /// `XDG_CURRENT_DESKTOP`, lowercased: colon-separated names like `ubuntu:gnome`.
    pub desktop: String,
    pub hyprland_socket: Option<PathBuf>,
    pub sway_socket: Option<PathBuf>,
}

impl Session {
    fn from_env() -> Self {
        Self::from_vars(|k| std::env::var(k).ok(), |p| p.exists())
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>, exists: impl Fn(&Path) -> bool) -> Self {
        let set = |k: &str| var(k).filter(|v| !v.trim().is_empty());
        let hyprland_socket = set("HYPRLAND_INSTANCE_SIGNATURE").map(|sig| {
            // Hyprland 0.40 moved its sockets from /tmp to the runtime directory.
            let runtime = set("XDG_RUNTIME_DIR")
                .map(|dir| Path::new(&dir).join("hypr").join(&sig).join(".socket.sock"));
            runtime
                .filter(|p| exists(p))
                .unwrap_or_else(|| Path::new("/tmp/hypr").join(&sig).join(".socket.sock"))
        });
        Session {
            wayland: set("WAYLAND_DISPLAY").is_some()
                || set("XDG_SESSION_TYPE").is_some_and(|t| t.eq_ignore_ascii_case("wayland")),
            x11: set("DISPLAY").is_some(),
            desktop: set("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .to_lowercase(),
            hyprland_socket,
            sway_socket: set("SWAYSOCK").map(PathBuf::from),
        }
    }

    /// Whether `XDG_CURRENT_DESKTOP` names this desktop (`ubuntu:GNOME` is GNOME).
    fn is(&self, desktop: &str) -> bool {
        self.desktop.split(':').any(|d| d == desktop)
    }

    fn idle_kind(&self) -> IdleKind {
        if self.is("gnome") {
            // Mutter knows about every input, on X11 and Wayland alike.
            IdleKind::Mutter
        } else if self.wayland {
            IdleKind::WaylandNotify
        } else if self.x11 {
            IdleKind::X11
        } else {
            IdleKind::None
        }
    }

    fn focus_kind(&self) -> FocusKind {
        if !self.wayland {
            return if self.x11 {
                FocusKind::X11
            } else {
                FocusKind::None
            };
        }
        if self.hyprland_socket.is_some() {
            FocusKind::Hyprland
        } else if self.sway_socket.is_some() {
            FocusKind::Sway
        } else if self.is("kde") {
            FocusKind::KWin
        } else if self.is("gnome") {
            FocusKind::GnomeShell
        } else {
            FocusKind::None
        }
    }
}

/// The D-Bus session bus, connected on first use and again after it goes away. Clones share
/// one connection.
#[derive(Clone, Default)]
struct Bus(Arc<tokio::sync::Mutex<BusState>>);

#[derive(Default)]
struct BusState {
    conn: Option<zbus::Connection>,
    /// Connecting just failed: not again before this.
    next_try: Option<Instant>,
}

impl Bus {
    async fn get(&self) -> Result<zbus::Connection> {
        let mut state = self.0.lock().await;
        if let Some(conn) = state.conn.as_ref().filter(|c| !c.is_closed()) {
            return Ok(conn.clone());
        }
        state.conn = None;
        if state.next_try.is_some_and(|at| Instant::now() < at) {
            anyhow::bail!("no D-Bus session bus");
        }
        let connecting = tokio::time::timeout(CALL_TIMEOUT, zbus::Connection::session()).await;
        // Whatever comes of it, so a bus that drops everyone isn't asked every second.
        state.next_try = Some(Instant::now() + RECONNECT_AFTER);
        let conn = connecting
            .context("the D-Bus session bus did not answer in time")?
            .context("can't reach the D-Bus session bus")?;
        state.conn = Some(conn.clone());
        Ok(conn)
    }
}

/// Call a D-Bus method, giving up after [`CALL_TIMEOUT`].
async fn call<A>(
    bus: &zbus::Connection,
    (dest, path, iface): (&str, &str, &str),
    method: &str,
    args: &A,
) -> Result<zbus::Message>
where
    A: serde::Serialize + zbus::zvariant::DynamicType,
{
    let call = bus.call_method(Some(dest), path, Some(iface), method, args);
    Ok(tokio::time::timeout(CALL_TIMEOUT, call)
        .await
        .with_context(|| format!("{dest} did not answer {method} in time"))??)
}

/// A process's executable.
fn exe_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The file name (without directory) of an executable. The window class or app id is
/// usually more telling; this catches apps that set neither.
fn exe_name(exe: &Path) -> Option<String> {
    Some(exe.file_stem()?.to_string_lossy().into_owned())
}

/// Logs the first failure of a backend in a row, so a missing service doesn't fill the log
/// every five seconds.
#[derive(Default)]
struct Warned(bool);

impl Warned {
    fn ok(&mut self) {
        self.0 = false;
    }

    fn fail(&mut self, what: &str, e: &anyhow::Error) {
        if !std::mem::replace(&mut self.0, true) {
            tracing::warn!(error = %format!("{e:#}"), "presence: can't read {what}");
        } else {
            tracing::debug!(error = %format!("{e:#}"), "presence: can't read {what}");
        }
    }
}

/// An X11 connection, opened on first use and again after it breaks.
#[derive(Default)]
struct X11 {
    conn: Option<Box<X11Conn>>,
}

struct X11Conn {
    conn: RustConnection,
    root: xproto::Window,
    active_window: xproto::Atom,
    wm_pid: xproto::Atom,
}

impl X11 {
    fn conn(&mut self) -> Result<&X11Conn> {
        if self.conn.is_none() {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn
                .setup()
                .roots
                .get(screen)
                .context("the X server has no such screen")?
                .root;
            let active_window = conn
                .intern_atom(false, b"_NET_ACTIVE_WINDOW")?
                .reply()?
                .atom;
            let wm_pid = conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
            self.conn = Some(Box::new(X11Conn {
                conn,
                root,
                active_window,
                wm_pid,
            }));
        }
        Ok(self.conn.as_ref().expect("connected above"))
    }

    /// Runs `f` on the connection; a broken connection is dropped and reopened next time.
    fn with<T>(&mut self, f: impl FnOnce(&X11Conn) -> Result<T, ReplyError>) -> Result<T> {
        let result = f(self.conn()?);
        if let Err(ReplyError::ConnectionError(_)) = result {
            self.conn = None;
        }
        Ok(result?)
    }

    fn idle(&mut self) -> Result<Duration> {
        self.with(|x| {
            let info = x.conn.screensaver_query_info(x.root)?.reply()?;
            Ok(Duration::from_millis(info.ms_since_user_input.into()))
        })
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        self.with(|x| {
            let at = x.conn.query_pointer(x.root)?.reply()?;
            Ok((at.root_x.into(), at.root_y.into()))
        })
    }

    fn window(&mut self) -> Result<Window> {
        let result = self.with(|x| {
            let active = x
                .conn
                .get_property(false, x.root, x.active_window, AtomEnum::WINDOW, 0, 1)?
                .reply()?;
            if active.type_ == x11rb::NONE {
                // The window manager doesn't publish the active window.
                return Ok(Window::Unknown);
            }
            let Some(win) = active
                .value32()
                .and_then(|mut v| v.next())
                .filter(|&w| w != x11rb::NONE)
            else {
                return Ok(Window::Nothing);
            };
            // WM_CLASS is "instance\0class\0", e.g. "code\0Code\0".
            let class = x
                .conn
                .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?
                .reply()?;
            let mut names: Vec<String> = class
                .value
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect();
            let pid = x
                .conn
                .get_property(false, win, x.wm_pid, AtomEnum::CARDINAL, 0, 1)?
                .reply()?
                .value32()
                .and_then(|mut v| v.next());
            let exe = pid.and_then(exe_path);
            names.extend(exe.as_deref().and_then(exe_name));
            Ok(Window::App { names, exe })
        });
        match result {
            // The window closed between two requests: ask again next time.
            Err(e) if matches!(e.downcast_ref(), Some(ReplyError::X11Error(_))) => {
                Ok(Window::Unknown)
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn session(vars: &[(&str, &str)]) -> Session {
        session_with(vars, |_| false)
    }

    fn session_with(vars: &[(&str, &str)], exists: impl Fn(&Path) -> bool) -> Session {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        Session::from_vars(|k| vars.get(k).map(|v| v.to_string()), exists)
    }

    #[test]
    fn x11_sessions_ask_the_x_server() {
        let s = session(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "XFCE")]);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::X11, FocusKind::X11)
        );
        // KDE on X11 too: the X server knows the focused window.
        let s = session(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "KDE")]);
        assert_eq!(s.focus_kind(), FocusKind::X11);
    }

    #[test]
    fn gnome_takes_idle_time_from_mutter_on_x11_and_wayland() {
        let s = session(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::Mutter, FocusKind::X11)
        );
        let s = session(&[
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0"),
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
        ]);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::Mutter, FocusKind::GnomeShell)
        );
    }

    #[test]
    fn wayland_never_asks_xwayland() {
        let s = session(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("DISPLAY", ":1"),
            ("XDG_CURRENT_DESKTOP", "KDE"),
        ]);
        assert!(s.wayland);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::WaylandNotify, FocusKind::KWin)
        );
        let s = session(&[("WAYLAND_DISPLAY", "wayland-1"), ("DISPLAY", ":0")]);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::WaylandNotify, FocusKind::None)
        );
    }

    #[test]
    fn compositors_with_an_ipc_socket_are_asked_directly() {
        let s = session(&[
            ("WAYLAND_DISPLAY", "w"),
            ("SWAYSOCK", "/run/user/1000/sway.sock"),
        ]);
        assert_eq!(s.focus_kind(), FocusKind::Sway);
        let vars = [
            ("WAYLAND_DISPLAY", "w"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ];
        let s = session_with(&vars, |p| p.starts_with("/run/user/1000"));
        assert_eq!(s.focus_kind(), FocusKind::Hyprland);
        assert_eq!(
            s.hyprland_socket.as_deref(),
            Some(Path::new("/run/user/1000/hypr/abc/.socket.sock"))
        );
        // Older Hyprland keeps its socket in /tmp.
        let s = session(&vars);
        assert_eq!(
            s.hyprland_socket.as_deref(),
            Some(Path::new("/tmp/hypr/abc/.socket.sock"))
        );
    }

    #[test]
    fn no_display_means_nothing_to_ask() {
        let s = session(&[("DISPLAY", " ")]);
        assert_eq!(
            (s.idle_kind(), s.focus_kind()),
            (IdleKind::None, FocusKind::None)
        );
    }
}
