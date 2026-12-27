//! How long since the last keyboard or mouse input, on Linux.

use std::convert::Infallible;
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

use super::{call, Bus, IdleKind, Session, Warned, RECONNECT_AFTER, X11};

pub(super) struct IdleSource {
    kind: Kind,
    warned: Warned,
}

enum Kind {
    /// GNOME's compositor, over D-Bus. On GNOME under X11 the X server is asked if Mutter
    /// doesn't answer.
    Mutter(Bus, Option<X11>),
    WaylandNotify(WaylandIdle),
    X11(X11),
    None,
}

impl IdleSource {
    pub fn new(kind: IdleKind, session: &Session, bus: Bus) -> Self {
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
            Kind::Mutter(bus, x11) => match (mutter(bus).await, x11) {
                (Err(_), Some(x11)) => x11.idle().map(Some),
                (idle, _) => idle.map(Some),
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

async fn mutter(bus: &Bus) -> Result<Duration> {
    const MONITOR: (&str, &str, &str) = (
        "org.gnome.Mutter.IdleMonitor",
        "/org/gnome/Mutter/IdleMonitor/Core",
        "org.gnome.Mutter.IdleMonitor",
    );
    let reply = call(&bus.get().await?, MONITOR, "GetIdletime", &()).await?;
    let ms: u64 = reply.body().deserialize()?;
    Ok(Duration::from_millis(ms))
}

/// The compositor says "idle" after this long without input, and "resumed" at the next
/// input. Short, so the moment of the last input is known to within a second.
const NOTIFY_AFTER: Duration = Duration::from_secs(1);

/// The compositor counts from when we connect, so it says "idle" about [`NOTIFY_AFTER`]
/// later to someone who has been away for an hour. One that hasn't by now sees input.
const FIRST_WORD: Duration = Duration::from_millis(1500);

/// Idle time from the Wayland compositor: `ext-idle-notify-v1`, the standard protocol (KWin,
/// Sway, Hyprland, other wlroots compositors), or where a compositor predates it, KDE's
/// older `org_kde_kwin_idle` (see [`watch`]). Both only say when you go idle and come back,
/// so a thread listens and keeps the time it last went idle. It connects again when the
/// compositor goes away (a restart, a crash).
struct WaylandIdle {
    state: Arc<Mutex<IdleState>>,
}

#[derive(Default)]
struct IdleState {
    listening: bool,
    failed: Option<String>,
    /// When we connected, until the compositor first says something.
    unheard_since: Option<SystemTime>,
    /// There was no input since we connected, so when the last one was isn't known.
    away: bool,
    /// When the compositor last said idle, unless input came since. Wall-clock time, so a
    /// suspend in between counts as idle.
    idle_since: Option<SystemTime>,
}

impl IdleState {
    /// The compositor will tell us from `now` on. What an earlier one said is void.
    fn connected(&mut self, now: SystemTime) {
        *self = IdleState {
            listening: true,
            unheard_since: Some(now),
            ..IdleState::default()
        };
    }

    fn lost(&mut self, why: String) {
        *self = IdleState {
            failed: Some(why),
            ..IdleState::default()
        };
    }

    /// We connected less than [`FIRST_WORD`] ago and have heard nothing since.
    fn too_early(&self, now: SystemTime) -> bool {
        self.unheard_since
            .is_some_and(|at| now.duration_since(at).unwrap_or_default() < FIRST_WORD)
    }

    /// `None` while when you last gave input isn't known.
    fn idle(&self, now: SystemTime) -> Option<Duration> {
        let known = self.listening && !self.away && !self.too_early(now);
        known.then(|| idle_from(self.idle_since, now))
    }

    /// The compositor said you went idle (`true`) or came back (`false`), at `now`. Both
    /// protocols say the same two things.
    fn went(&mut self, idle: bool, now: SystemTime) {
        self.away = idle && self.too_early(now);
        self.unheard_since = None;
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
            .spawn(move || loop {
                let Err(e) = listen(&thread_state);
                lock(&thread_state).lost(format!("{e:#}"));
                std::thread::sleep(RECONNECT_AFTER);
            });
        if let Err(e) = spawned {
            lock(&state).lost(e.to_string());
        }
        WaylandIdle { state }
    }

    /// `None` until the listener is set up and there was input.
    fn get(&self) -> Result<Option<Duration>> {
        let state = lock(&self.state);
        if let Some(e) = &state.failed {
            anyhow::bail!("{e}");
        }
        Ok(state.idle(SystemTime::now()))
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

/// Listens until the compositor goes away.
fn listen(state: &Arc<Mutex<IdleState>>) -> Result<Infallible> {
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
    lock(state).connected(SystemTime::now());
    let mut listener = Listener {
        state: state.clone(),
    };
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

    #[test]
    fn connecting_is_not_input() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let after = |ms: u64| at + Duration::from_millis(ms);
        let mut state = IdleState::default();
        assert_eq!(state.idle(at), None);
        // Nobody there: idle a second after connecting, which says nothing about before.
        state.connected(at);
        assert_eq!(state.idle(after(500)), None);
        state.went(true, after(1000));
        assert_eq!(state.idle(after(60_000)), None);
        // From the first input on, it's known.
        state.went(false, after(61_000));
        assert_eq!(state.idle(after(61_500)), Some(Duration::ZERO));
        state.went(true, after(70_000));
        assert_eq!(state.idle(after(72_000)), Some(Duration::from_secs(3)));
        // Typing all along: the compositor has nothing to say.
        state.connected(at);
        assert_eq!(state.idle(after(1600)), Some(Duration::ZERO));
        state.went(true, after(9000));
        assert_eq!(state.idle(after(9000)), Some(NOTIFY_AFTER));
    }

    #[test]
    fn a_compositor_that_went_away_leaves_nothing_behind() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let mut state = IdleState::default();
        state.connected(at);
        state.went(false, at + Duration::from_secs(2));
        state.lost("gone".into());
        assert_eq!(state.idle(at + Duration::from_secs(5)), None);
        assert_eq!(state.failed.as_deref(), Some("gone"));
        // Back: the failure is over, and what the last one said doesn't count.
        state.connected(at + Duration::from_secs(10));
        assert_eq!(state.failed, None);
        assert_eq!(state.idle(at + Duration::from_secs(10)), None);
    }
}
