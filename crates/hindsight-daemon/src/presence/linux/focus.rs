//! Which app owns the focused window, on Linux.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use super::{call, exe_name, exe_path, Bus, FocusKind, Session, Warned, Window, CALL_TIMEOUT, X11};

pub(super) struct FocusSource {
    kind: Kind,
    warned: Warned,
}

enum Kind {
    X11(X11),
    Hyprland(PathBuf),
    Sway(PathBuf),
    KWin(KWin),
    GnomeShell(Bus),
    None,
}

impl FocusSource {
    pub async fn new(kind: FocusKind, session: &Session, bus: Bus) -> Self {
        let kind = match kind {
            FocusKind::X11 => Kind::X11(X11::default()),
            FocusKind::Hyprland => {
                Kind::Hyprland(session.hyprland_socket.clone().unwrap_or_default())
            }
            FocusKind::Sway => Kind::Sway(session.sway_socket.clone().unwrap_or_default()),
            FocusKind::KWin => Kind::KWin(KWin::new(bus).await),
            FocusKind::GnomeShell => Kind::GnomeShell(bus),
            FocusKind::None => Kind::None,
        };
        FocusSource {
            kind,
            warned: Warned::default(),
        }
    }

    pub async fn get(&mut self) -> Window {
        let result = match &mut self.kind {
            Kind::X11(x11) => x11.window(),
            Kind::Hyprland(socket) => hyprland(socket).await,
            Kind::Sway(socket) => sway(socket).await,
            Kind::KWin(kwin) => kwin.window().await,
            Kind::GnomeShell(bus) => gnome_shell(bus).await,
            Kind::None => Ok(Window::Unknown),
        };
        match result {
            Ok(window) => {
                self.warned.ok();
                window
            }
            Err(e) => {
                self.warned.fail("the focused app", &e);
                Window::Unknown
            }
        }
    }
}

/// The app that goes by `names`, and by its program's file name.
fn app(names: impl IntoIterator<Item = Option<String>>, exe: Option<PathBuf>) -> Window {
    let names: Vec<String> = names
        .into_iter()
        .chain([exe.as_deref().and_then(exe_name)])
        .flatten()
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        Window::Nothing
    } else {
        Window::App { names, exe }
    }
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn pid_of(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|p| u32::try_from(p).ok())
}

// ---- Hyprland ------------------------------------------------------------------------------

async fn hyprland(socket: &Path) -> Result<Window> {
    let reply = tokio::time::timeout(CALL_TIMEOUT, async {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(b"j/activewindow").await?;
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await?;
        anyhow::Ok(reply)
    })
    .await
    .context("Hyprland did not answer in time")?
    .with_context(|| format!("can't ask Hyprland at {}", socket.display()))?;
    Ok(hyprland_window(&serde_json::from_slice(&reply)?))
}

/// Hyprland's `activewindow` reply; `{}` when nothing is focused.
fn hyprland_window(v: &Value) -> Window {
    app(
        [str_of(&v["class"]), str_of(&v["initialClass"])],
        pid_of(&v["pid"]).and_then(exe_path),
    )
}

// ---- Sway ----------------------------------------------------------------------------------

const I3_MAGIC: &[u8; 6] = b"i3-ipc";
const I3_GET_TREE: u32 = 4;
/// A window tree is a few hundred kilobytes at most.
const I3_MAX_REPLY: usize = 16 << 20;

async fn sway(socket: &Path) -> Result<Window> {
    let tree = tokio::time::timeout(CALL_TIMEOUT, async {
        let mut stream = UnixStream::connect(socket).await?;
        let mut request = I3_MAGIC.to_vec();
        request.extend(0u32.to_ne_bytes());
        request.extend(I3_GET_TREE.to_ne_bytes());
        stream.write_all(&request).await?;
        let mut header = [0u8; 14];
        stream.read_exact(&mut header).await?;
        anyhow::ensure!(&header[..6] == I3_MAGIC, "not an i3/Sway IPC reply");
        let len = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
        anyhow::ensure!(len <= I3_MAX_REPLY, "Sway's reply is too large");
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await?;
        anyhow::Ok(payload)
    })
    .await
    .context("Sway did not answer in time")?
    .with_context(|| format!("can't ask Sway at {}", socket.display()))?;
    Ok(sway_window(&serde_json::from_slice(&tree)?))
}

/// The focused node of Sway's window tree. A focused workspace means no window is.
fn sway_window(tree: &Value) -> Window {
    let Some(node) = find_focused(tree) else {
        return Window::Nothing;
    };
    let props = &node["window_properties"];
    app(
        [
            str_of(&node["app_id"]),
            str_of(&props["class"]),
            str_of(&props["instance"]),
        ],
        pid_of(&node["pid"]).and_then(exe_path),
    )
}

fn find_focused(node: &Value) -> Option<&Value> {
    if node["focused"].as_bool() == Some(true) {
        return Some(node);
    }
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|k| node[k].as_array())
        .flatten()
        .find_map(find_focused)
}

// ---- GNOME Shell ---------------------------------------------------------------------------

const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// GNOME Shell's running apps, one marked active. GNOME refuses this to ordinary apps unless
/// the user turns introspection on.
async fn gnome_shell(bus: &Bus) -> Result<Window> {
    const INTROSPECT: (&str, &str, &str) = (
        "org.gnome.Shell.Introspect",
        "/org/gnome/Shell/Introspect",
        "org.gnome.Shell.Introspect",
    );
    let reply = match call(&bus.get().await?, INTROSPECT, "GetRunningApplications", &()).await {
        Err(e) if is_access_denied(&e) => anyhow::bail!(
            "GNOME only tells apps which window is focused after \
             `gsettings set org.gnome.shell introspect true`; until then any input counts"
        ),
        other => other?,
    };
    let apps: HashMap<String, HashMap<String, zbus::zvariant::OwnedValue>> =
        reply.body().deserialize()?;
    Ok(gnome_window(apps.into_iter().map(|(id, info)| {
        (id, info.contains_key("active-on-seats"))
    })))
}

fn is_access_denied(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<zbus::Error>(),
        Some(zbus::Error::MethodError(name, _, _)) if name.as_str() == ACCESS_DENIED
    )
}

/// The active app's id, a desktop file name like `org.gnome.Ptyxis.desktop`. GNOME doesn't
/// say which process it is.
fn gnome_window(apps: impl IntoIterator<Item = (String, bool)>) -> Window {
    let active = apps
        .into_iter()
        .find_map(|(id, active)| active.then_some(id));
    app([active], None)
}

// ---- KWin ----------------------------------------------------------------------------------

/// KWin (KDE Plasma) keeps the active window to itself under Wayland, but it runs scripts.
/// This one reports every focus change to us over D-Bus: the window's class and process.
const KWIN_SCRIPT: &str = r#"(function () {
    function report(w) {
        callDBus("{bus}", "{path}", "{iface}", "Focused",
            w ? String(w.resourceClass) : "",
            w ? String(w.resourceName) : "",
            w ? String(w.pid) : "0");
    }
    if (workspace.windowActivated) {
        workspace.windowActivated.connect(report);
        report(workspace.activeWindow);
    } else {
        workspace.clientActivated.connect(report);
        report(workspace.activeClient);
    }
})();
"#;
const KWIN_PLUGIN: &str = "hindsight-presence";
const KWIN_SCRIPTING: (&str, &str, &str) = ("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting");
const DBUS: (&str, &str, &str) = (
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
);
const REPORT_PATH: &str = "/dev/hindsight/Presence";
const REPORT_IFACE: &str = "dev.hindsight.Presence";
/// How long to wait before loading the script again after KWin refused it.
const KWIN_RETRY: Duration = Duration::from_secs(60);

struct KWin {
    bus: Bus,
    /// The last report. `None` until the script has reported once.
    focused: Arc<Mutex<Option<Window>>>,
    /// The bus names of us and of the KWin the script was last given to. A KWin that
    /// restarted has another and lost the script; so do we on a new bus, where the script
    /// can't reach us.
    between: Option<(String, String)>,
    loaded: bool,
    next_try: Instant,
}

impl KWin {
    async fn new(bus: Bus) -> Self {
        let mut kwin = KWin {
            bus,
            focused: Arc::default(),
            between: None,
            loaded: false,
            next_try: Instant::now(),
        };
        if let Err(e) = kwin.window().await {
            tracing::warn!(error = %format!("{e:#}"), "presence: KWin didn't load the focus script");
        }
        kwin
    }

    /// The last report is from a script that's gone: it says nothing about now.
    fn forget(&mut self) {
        self.between = None;
        self.loaded = false;
        self.next_try = Instant::now();
        *self.focused.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The bus, and the names we and KWin have on it now.
    async fn meet(&self) -> Result<(zbus::Connection, (String, String))> {
        let bus = self.bus.get().await?;
        let us = bus.unique_name().context("the bus gave us no name")?;
        let us = us.to_string();
        let kwin: String = call(&bus, DBUS, "GetNameOwner", &(KWIN_SCRIPTING.0,))
            .await
            .context("KWin isn't on the session bus")?
            .body()
            .deserialize()?;
        Ok((bus, (us, kwin)))
    }

    async fn load(&mut self, bus: &zbus::Connection, us: &str) -> Result<()> {
        self.next_try = Instant::now() + KWIN_RETRY;
        let reporter = Reporter {
            focused: self.focused.clone(),
        };
        // Already there when KWin restarted: the one there reports to the same place.
        bus.object_server().at(REPORT_PATH, reporter).await?;
        let script = KWIN_SCRIPT
            .replace("{bus}", us)
            .replace("{path}", REPORT_PATH)
            .replace("{iface}", REPORT_IFACE);
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let file = dir.join("hindsight-kwin-presence.js");
        std::fs::write(&file, script).with_context(|| format!("writing {}", file.display()))?;
        // An earlier run's script reports to a bus name that is gone: replace it.
        let _ = call(bus, KWIN_SCRIPTING, "unloadScript", &(KWIN_PLUGIN,)).await;
        let path = file.to_string_lossy();
        let id: i32 = call(
            bus,
            KWIN_SCRIPTING,
            "loadScript",
            &(path.as_ref(), KWIN_PLUGIN),
        )
        .await?
        .body()
        .deserialize()?;
        anyhow::ensure!(id >= 0, "KWin refused the script");
        call(bus, KWIN_SCRIPTING, "start", &()).await?;
        self.loaded = true;
        Ok(())
    }

    async fn window(&mut self) -> Result<Window> {
        let (bus, between) = match self.meet().await {
            Ok(met) => met,
            Err(e) => {
                self.forget();
                return Err(e);
            }
        };
        if self.between.as_ref() != Some(&between) {
            self.forget();
            self.between = Some(between.clone());
        }
        if !self.loaded {
            if Instant::now() < self.next_try {
                return Ok(Window::Unknown);
            }
            self.load(&bus, &between.0).await?;
        }
        let focused = self.focused.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(focused.clone().unwrap_or(Window::Unknown))
    }
}

/// Receives the KWin script's reports.
struct Reporter {
    focused: Arc<Mutex<Option<Window>>>,
}

#[zbus::interface(name = "dev.hindsight.Presence")]
impl Reporter {
    /// `class` and `name` are the window's resource class and name; `pid` its process, as
    /// text (KWin's scripts pass numbers as doubles). All empty when nothing is focused.
    fn focused(&self, class: String, name: String, pid: String) {
        let window = kwin_window(class, name, &pid);
        *self.focused.lock().unwrap_or_else(PoisonError::into_inner) = Some(window);
    }
}

fn kwin_window(class: String, name: String, pid: &str) -> Window {
    let exe = pid.parse::<u32>().ok().and_then(exe_path);
    // A window with no class and no name is no window at all.
    if class.is_empty() && name.is_empty() {
        return Window::Nothing;
    }
    app([Some(class), Some(name)], exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(w: Window) -> Vec<String> {
        match w {
            Window::App { names, .. } => names,
            other => panic!("expected an app, got {other:?}"),
        }
    }

    #[test]
    fn hyprland_reports_the_window_class() {
        let v = json!({"class": "kitty", "initialClass": "kitty", "pid": 0, "title": "~"});
        assert_eq!(names(hyprland_window(&v)), ["kitty", "kitty"]);
        assert_eq!(hyprland_window(&json!({})), Window::Nothing);
    }

    #[test]
    fn sway_finds_the_focused_node_anywhere_in_the_tree() {
        let tree = json!({
            "type": "root", "focused": false,
            "nodes": [{
                "type": "output", "focused": false,
                "nodes": [{
                    "type": "workspace", "focused": false,
                    "nodes": [{"type": "con", "focused": false, "app_id": "firefox"}],
                    "floating_nodes": [{
                        "type": "floating_con", "focused": true, "app_id": null,
                        "window_properties": {"class": "Code", "instance": "code"}
                    }]
                }]
            }]
        });
        assert_eq!(names(sway_window(&tree)), ["Code", "code"]);
    }

    #[test]
    fn sway_with_a_focused_workspace_has_no_window() {
        let tree = json!({"nodes": [{"type": "workspace", "focused": true, "nodes": []}]});
        assert_eq!(sway_window(&tree), Window::Nothing);
        assert_eq!(sway_window(&json!({"nodes": []})), Window::Nothing);
    }

    #[test]
    fn gnome_reports_the_active_app() {
        let apps = vec![
            ("org.mozilla.firefox.desktop".to_string(), false),
            ("org.gnome.Ptyxis.desktop".to_string(), true),
        ];
        assert_eq!(names(gnome_window(apps)), ["org.gnome.Ptyxis.desktop"]);
        assert_eq!(
            gnome_window(vec![("code.desktop".into(), false)]),
            Window::Nothing
        );
    }

    #[test]
    fn kwin_reports_class_and_name() {
        let w = kwin_window("org.kde.konsole".into(), "konsole".into(), "0");
        assert_eq!(names(w), ["org.kde.konsole", "konsole"]);
        assert_eq!(
            kwin_window(String::new(), String::new(), "0"),
            Window::Nothing
        );
        // A bad pid only loses the executable name.
        assert_eq!(
            names(kwin_window("code".into(), String::new(), "x")),
            ["code"]
        );
    }
}
