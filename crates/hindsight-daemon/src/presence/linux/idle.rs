//! How long since the last keyboard or mouse input, on Linux.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols_plasma::idle::client::{
    org_kde_kwin_idle::OrgKdeKwinIdle,
    org_kde_kwin_idle_timeout::{self, OrgKdeKwinIdleTimeout},
};

use super::{call, IdleKind, Session, Warned, X11};

pub(super) struct IdleSource {
    kind: Kind,
    warned: Warned,
}

enum Kind {
    /// GNOME's compositor, over D-Bus. On GNOME under X11 the X server is asked if Mutter
    /// doesn't answer.
    Mutter(Option<zbus::Connection>, Option<X11>),
    WaylandNotify(WaylandIdle),
    X11(X11),
    None,
}

impl IdleSource {
    pub fn new(kind: IdleKind, session: &Session, bus: Option<zbus::Connection>) -> Self {
        let kind = match kind {
            IdleKind::Mutter => {
                let x11 = (session.x11 && !session.wayland).then(X11::default);
                Kind::Mutter(bus, x11)
            }
            IdleKind::WaylandNotify => Kind::WaylandNotify(WaylandIdle::start()),
            IdleKind::X11 => Kind::X11(X11::default()),
            IdleKind::None => Kind::None,
        };
        IdleSource {
            kind,
            warned: Warned::default(),
        }
    }

    pub async fn get(&mut self) -> Option<Duration> {
        let result = match &mut self.kind {
            Kind::Mutter(bus, x11) => match (bus.as_ref(), x11) {
                (Some(bus), None) => mutter(bus).await.map(Some),
                (Some(bus), Some(x11)) => match mutter(bus).await {
                    Ok(idle) => Ok(Some(idle)),
                    Err(_) => x11.idle().map(Some),
                },
                (None, Some(x11)) => x11.idle().map(Some),
                (None, None) => Err(anyhow::anyhow!("no D-Bus session bus")),
            },
            Kind::WaylandNotify(w) => w.get(),
            Kind::X11(x11) => x11.idle().map(Some),
            Kind::None => Ok(None),
        };
        match result {
            Ok(idle) => {
                self.warned.ok();
                idle
            }
            Err(e) => {
                self.warned.fail("the idle time", &e);
                None
            }
        }
    }
}

async fn mutter(bus: &zbus::Connection) -> Result<Duration> {
    const MONITOR: (&str, &str, &str) = (
        "org.gnome.Mutter.IdleMonitor",
        "/org/gnome/Mutter/IdleMonitor/Core",
        "org.gnome.Mutter.IdleMonitor",
    );
    let reply = call(bus, MONITOR, "GetIdletime", &()).await?;
    let ms: u64 = reply.body().deserialize()?;
    Ok(Duration::from_millis(ms))
}

/// The compositor says "idle" after this long without input, and "resumed" at the next
/// input. Short, so the moment of the last input is known to within a second.
const NOTIFY_AFTER: Duration = Duration::from_secs(1);

/// Idle time from the Wayland compositor: `ext-idle-notify-v1`, the standard protocol (KWin,
/// Sway, Hyprland, other wlroots compositors), or where a compositor predates it, KDE's
/// older `org_kde_kwin_idle` (see [`watch`]). Both only say when you go idle and come back,
/// so a thread listens and keeps the time it last went idle.
struct WaylandIdle {
    state: Arc<Mutex<IdleState>>,
}

#[derive(Default)]
struct IdleState {
    listening: bool,
    failed: Option<String>,
    /// When the compositor last said idle, unless input came since. Wall-clock time, so a
    /// suspend in between counts as idle.
    idle_since: Option<SystemTime>,
}

impl IdleState {
    /// The compositor said you went idle (`true`) or came back (`false`), at `now`. Both
    /// protocols say the same two things.
    fn went(&mut self, idle: bool, now: SystemTime) {
        self.idle_since = idle.then_some(now);
    }
}

fn lock(state: &Mutex<IdleState>) -> std::sync::MutexGuard<'_, IdleState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WaylandIdle {
    fn start() -> Self {
        let state = Arc::new(Mutex::new(IdleState::default()));
        let thread_state = state.clone();
        let spawned = std::thread::Builder::new()
            .name("presence-wayland".into())
            .spawn(move || {
                if let Err(e) = listen(thread_state.clone()) {
                    lock(&thread_state).failed = Some(format!("{e:#}"));
                }
            });
        if let Err(e) = spawned {
            lock(&state).failed = Some(e.to_string());
        }
        WaylandIdle { state }
    }

    /// `None` until the listener is set up.
    fn get(&self) -> Result<Option<Duration>> {
        let state = lock(&self.state);
        if let Some(e) = &state.failed {
            anyhow::bail!("{e}");
        }
        if !state.listening {
            return Ok(None);
        }
        Ok(Some(idle_from(state.idle_since, SystemTime::now())))
    }
}

/// Idle went in at `idle_since`, [`NOTIFY_AFTER`] after the last input. Not idle: there was
/// input within the last second.
fn idle_from(idle_since: Option<SystemTime>, now: SystemTime) -> Duration {
    match idle_since {
        Some(at) => now.duration_since(at).unwrap_or_default() + NOTIFY_AFTER,
        None => Duration::ZERO,
    }
}

fn listen(state: Arc<Mutex<IdleState>>) -> Result<()> {
    let conn = Connection::connect_to_env().context("can't connect to the Wayland compositor")?;
    let (globals, mut queue) = registry_queue_init::<Listener>(&conn)?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).context("no seat")?;
    let timeout = u32::try_from(NOTIFY_AFTER.as_millis()).unwrap_or(u32::MAX);
    let watching = watch(&globals, &qh, &seat, timeout)?;
    tracing::info!(
        protocol = watching.name(),
        "presence: idle time from the compositor"
    );
    lock(&state).listening = true;
    let mut listener = Listener { state };
    loop {
        queue.blocking_dispatch(&mut listener)?;
    }
}

/// Which protocol tells us about idle time. The notification object itself needn't be
/// kept: dropping a proxy doesn't destroy it, and its events keep coming to [`Listener`].
enum Watching {
    Standard,
    Kde,
}

impl Watching {
    fn name(&self) -> &'static str {
        match self {
            Watching::Standard => "ext-idle-notify-v1",
            Watching::Kde => "org_kde_kwin_idle",
        }
    }
}

/// Ask to be told about idle time, preferring the standard protocol. Compositors from
/// before it (KWin before Plasma 5.27, Sway before 1.8 and other wlroots compositors of
/// that age) offer only KDE's `org_kde_kwin_idle`, which says the same two things. Without
/// it, presence there would record no input at all, and since a prompt, an edit or a commit
/// only counts with input near it, nothing would count.
///
/// Both count idle inhibitors (a playing video keeps you "active") unless the standard
/// protocol is version 2, which can ignore them. Where the focused app is known, input
/// only counts while an agent app is focused, so a video in the browser doesn't make
/// anyone look busy; the old protocol is no worse there than version 1 of the standard.
fn watch(
    globals: &GlobalList,
    qh: &QueueHandle<Listener>,
    seat: &wl_seat::WlSeat,
    timeout: u32,
) -> Result<Watching> {
    if let Ok(notifier) = globals.bind::<ExtIdleNotifierV1, _, _>(qh, 1..=2, ()) {
        // Version 2 can ignore idle inhibitors: a playing video keeps the screen on, but it
        // isn't someone at the keyboard.
        if notifier.version() >= 2 {
            notifier.get_input_idle_notification(timeout, seat, qh, ());
        } else {
            notifier.get_idle_notification(timeout, seat, qh, ());
        }
        return Ok(Watching::Standard);
    }
    let kde: OrgKdeKwinIdle = globals
        .bind(qh, 1..=1, ())
        .context("the compositor offers neither ext-idle-notify-v1 nor org_kde_kwin_idle")?;
    kde.get_idle_timeout(seat, timeout, qh, ());
    Ok(Watching::Kde)
}

struct Listener {
    state: Arc<Mutex<IdleState>>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Listener {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Listener: ignore wl_seat::WlSeat);
delegate_noop!(Listener: ExtIdleNotifierV1);
delegate_noop!(Listener: OrgKdeKwinIdle);

impl Dispatch<ExtIdleNotificationV1, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = match event {
            ext_idle_notification_v1::Event::Idled => true,
            ext_idle_notification_v1::Event::Resumed => false,
            _ => return,
        };
        lock(&listener.state).went(idle, SystemTime::now());
    }
}

impl Dispatch<OrgKdeKwinIdleTimeout, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &OrgKdeKwinIdleTimeout,
        event: org_kde_kwin_idle_timeout::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = match event {
            org_kde_kwin_idle_timeout::Event::Idle => true,
            org_kde_kwin_idle_timeout::Event::Resumed => false,
            _ => return,
        };
        lock(&listener.state).went(idle, SystemTime::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_idle_counts_from_the_last_input() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        assert_eq!(idle_from(None, now), Duration::ZERO);
        // Said idle 9s ago, a second after the last input: 10s since it.
        let since = now - Duration::from_secs(9);
        assert_eq!(idle_from(Some(since), now), Duration::from_secs(10));
        // The clock went back: never negative.
        assert_eq!(
            idle_from(Some(now + Duration::from_secs(5)), now),
            NOTIFY_AFTER
        );
    }

    #[test]
    fn going_idle_and_coming_back_move_the_idle_time() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let mut state = IdleState::default();
        state.went(true, at);
        assert_eq!(state.idle_since, Some(at));
        assert_eq!(
            idle_from(state.idle_since, at + Duration::from_secs(30)),
            Duration::from_secs(31)
        );
        // Input again: no idle time at all, whichever protocol said so.
        state.went(false, at + Duration::from_secs(31));
        assert_eq!(state.idle_since, None);
        assert_eq!(idle_from(state.idle_since, at), Duration::ZERO);
    }
}
