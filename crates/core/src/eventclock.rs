//! "Event starting" toasts without polling.
//!
//! ASOP works out the `event.starting` alert when asked (15 minutes before a
//! "yes" sign-up's start, to 5 minutes after) and sends no stream notice when
//! that window opens: time passing changes no row. So the app keeps ONE timer,
//! armed for the next moment one of the player's own events becomes due, and
//! asks for alerts then. The timer thread exists only while such an event is
//! ahead; the list is re-read on sign-in, on an Events notice and when the
//! Events switch changes, never on a schedule of its own (except one re-read
//! every [`MAX_SLEEP`], since ASOP lists at most 14 days ahead).
//!
//! Times are worked out against ASOP's `serverNow`, so a PC clock that is off
//! doesn't move the toast.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use crate::contract::{EventPhase, EventsTab, RsvpStatus};
use crate::session::Session;
use crate::sos::iso_ms;
use crate::stream::Worker;

/// ASOP's alert opens this long before the start (`overlayAlerts.ts`).
pub const LEAD: Duration = Duration::from_secs(15 * 60);
/// ...and stays this long after it.
pub const AFTER: Duration = Duration::from_secs(5 * 60);
/// Wake a little after the window opens, so ASOP surely agrees it is open.
pub const MARGIN: Duration = Duration::from_secs(2);
/// Longest single sleep before reading the list again.
pub const MAX_SLEEP: Duration = Duration::from_secs(6 * 60 * 60);

/// What the event list says to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// One of the player's events is in its alert window now: ask for alerts.
    pub due_now: bool,
    /// Sleep this long, then read the list again. `None`: nothing ahead.
    pub wake_in: Option<Duration>,
}

/// Work out the plan from an events answer. Only "yes" sign-ups (what ASOP
/// alerts on), never cancelled or ended events.
pub fn plan(tab: &EventsTab) -> Plan {
    let Some(now) = iso_ms(&tab.server_now) else {
        return Plan { due_now: false, wake_in: None };
    };
    let (lead, after) = (LEAD.as_millis() as i64, AFTER.as_millis() as i64);
    let mut due_now = false;
    let mut next: Option<i64> = None;
    for e in &tab.events {
        if e.mine.status != RsvpStatus::Yes || matches!(e.phase, EventPhase::Cancelled | EventPhase::Ended) {
            continue;
        }
        let Some(start) = iso_ms(&e.start_time) else { continue };
        let opens = start - lead;
        if now >= opens && now < start + after {
            due_now = true;
        } else if opens > now {
            next = Some(next.map_or(opens, |n| n.min(opens)));
        }
    }
    let wake_in = next.map(|n| (Duration::from_millis((n - now) as u64) + MARGIN).min(MAX_SLEEP));
    Plan { due_now, wake_in }
}

/// Where the clock gets the event list (the session in the app, a fake in tests).
pub trait EventSource: Send + Sync {
    /// `GET /desktop/events`; `None` when it can't be read.
    fn events(&self) -> Option<EventsTab>;
    /// Signed in (the clock runs only then).
    fn signed_in(&self) -> bool;
}

impl EventSource for Session {
    fn events(&self) -> Option<EventsTab> {
        self.call(|c, t| c.events(t)).ok()
    }
    fn signed_in(&self) -> bool {
        self.is_signed_in()
    }
}

struct State {
    worker: Option<Worker>,
    gen: u64,
}

struct Inner {
    src: Arc<dyn EventSource>,
    client: crate::asop::Client,
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    on_due: Box<dyn Fn() + Send + Sync>,
    st: Mutex<State>,
    /// One refresh at a time (each one replaces the timer).
    refreshing: Mutex<()>,
    live: Arc<AtomicUsize>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The timer. Cheap to clone.
#[derive(Clone)]
pub struct EventClock {
    inner: Arc<Inner>,
}

impl EventClock {
    /// A clock; starts nothing. `enabled` reads the Events alert switch;
    /// `on_due` asks for alerts (the hub's `Fetch::Alerts`).
    pub fn new(
        src: Arc<dyn EventSource>,
        client: &crate::asop::Client,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
        on_due: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                src,
                client: client.fork(),
                enabled: Box::new(enabled),
                on_due: Box::new(on_due),
                st: Mutex::new(State { worker: None, gen: 0 }),
                refreshing: Mutex::new(()),
                live: Arc::new(AtomicUsize::new(0)),
            }),
        }
    }

    /// The app's clock: reads the list through `session`, on its HTTP agent.
    pub fn for_session(
        session: &Session,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
        on_due: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let client = session.caller().client().clone();
        Self::new(Arc::new(session.clone()), &client, enabled, on_due)
    }

    /// Timer threads alive (0 or 1).
    pub fn live_threads(&self) -> usize {
        self.inner.live.load(SeqCst)
    }

    /// Whether a timer is armed.
    pub fn armed(&self) -> bool {
        self.inner.lock().worker.is_some()
    }

    /// Read the list and re-arm. Blocking (one HTTP call): call it off the
    /// UI thread. Signed out or Events alerts off: just stop.
    pub fn refresh(&self) {
        let _one = self.inner.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        if !self.inner.src.signed_in() || !(self.inner.enabled)() {
            self.stop();
            return;
        }
        let Some(tab) = self.inner.src.events() else {
            // Can't read it now; the next notice or sign-in tries again.
            self.stop();
            return;
        };
        let p = plan(&tab);
        if p.due_now {
            (self.inner.on_due)();
        }
        self.arm(p.wake_in);
    }

    /// Stop the timer (sign-out, quit, switch off).
    pub fn stop(&self) {
        self.arm(None);
    }

    fn arm(&self, wake_in: Option<Duration>) {
        let old = {
            let mut st = self.inner.lock();
            st.gen += 1;
            let old = st.worker.take();
            if let Some(d) = wake_in {
                let gen = st.gen;
                let weak: Weak<Inner> = Arc::downgrade(&self.inner);
                st.worker = Worker::spawn("asop-event-clock", &self.inner.client, &self.inner.live, move |_c, stop| {
                    if stop.wait(d) {
                        return;
                    }
                    let Some(inner) = weak.upgrade() else { return };
                    if inner.lock().gen != gen {
                        return;
                    }
                    EventClock { inner }.refresh();
                })
                .ok();
            }
            old
        };
        if let Some(w) = old {
            w.halt();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{EventMine, EventRow};
    use crate::testutil::eventually;
    use std::sync::atomic::AtomicBool;

    const NOW: &str = "2026-12-03T20:00:00.000Z";

    fn row(start: &str, status: RsvpStatus, phase: EventPhase) -> EventRow {
        let mut v: EventRow = serde_json::from_value(serde_json::json!({
            "id": "e1", "name": "Op", "hostGuildId": "1", "hostName": "Org", "hostTag": "ORG",
            "guildId": "1", "guildIds": ["1"], "startTime": start, "endTime": null, "phase": "upcoming",
            "startVersion": "v", "musterPoint": null, "briefingSummary": null, "vcNames": [],
            "threadUrl": null, "webUrl": "https://asop.example/e", "briefingUrl": null,
            "yes": 1, "maybe": 0, "slots": null, "roles": [],
            "mine": { "status": "none", "role": null, "roleName": null, "waitlistRole": null,
                      "waitlistRoleName": null, "waitlistPlace": null },
            "canChange": true
        }))
        .expect("fixture row");
        v.mine = EventMine { status, ..v.mine };
        v.phase = phase;
        v
    }

    fn tab(now: &str, events: Vec<EventRow>) -> EventsTab {
        EventsTab { server_now: now.into(), events, more: 0, hidden_servers: 0, servers_unavailable: false }
    }

    #[test]
    fn plan_wakes_when_the_window_opens_on_asops_clock() {
        // Starts in 1 h: wake in 45 min (+ margin), nothing due.
        let p = plan(&tab(NOW, vec![row("2026-12-03T21:00:00.000Z", RsvpStatus::Yes, EventPhase::Upcoming)]));
        assert_eq!(p, Plan { due_now: false, wake_in: Some(Duration::from_secs(45 * 60) + MARGIN) });
        // Starts in 10 min: due now; nothing further ahead.
        let p = plan(&tab(NOW, vec![row("2026-12-03T20:10:00.000Z", RsvpStatus::Yes, EventPhase::Soon)]));
        assert_eq!(p, Plan { due_now: true, wake_in: None });
        // Started 4 min ago: still due; 6 min ago: over.
        assert!(plan(&tab(NOW, vec![row("2026-12-03T19:56:00.000Z", RsvpStatus::Yes, EventPhase::Live)])).due_now);
        assert_eq!(
            plan(&tab(NOW, vec![row("2026-12-03T19:54:00.000Z", RsvpStatus::Yes, EventPhase::Live)])),
            Plan { due_now: false, wake_in: None }
        );
    }

    #[test]
    fn plan_counts_only_yes_sign_ups_of_open_events() {
        let soon = "2026-12-03T20:05:00.000Z";
        for (s, ph) in [
            (RsvpStatus::Maybe, EventPhase::Soon),
            (RsvpStatus::None, EventPhase::Soon),
            (RsvpStatus::Yes, EventPhase::Cancelled),
            (RsvpStatus::Yes, EventPhase::Ended),
        ] {
            assert_eq!(plan(&tab(NOW, vec![row(soon, s, ph)])), Plan { due_now: false, wake_in: None }, "{s:?} {ph:?}");
        }
    }

    #[test]
    fn plan_takes_the_earliest_and_caps_long_sleeps() {
        let p = plan(&tab(
            NOW,
            vec![
                row("2026-12-03T23:00:00.000Z", RsvpStatus::Yes, EventPhase::Upcoming),
                row("2026-12-03T20:30:00.000Z", RsvpStatus::Yes, EventPhase::Upcoming),
                row("2026-12-03T20:10:00.000Z", RsvpStatus::Yes, EventPhase::Soon),
            ],
        ));
        assert_eq!(p, Plan { due_now: true, wake_in: Some(Duration::from_secs(15 * 60) + MARGIN) });
        let p = plan(&tab(NOW, vec![row("2026-12-10T20:00:00.000Z", RsvpStatus::Yes, EventPhase::Upcoming)]));
        assert_eq!(p.wake_in, Some(MAX_SLEEP));
        // A clock ASOP didn't send: no plan rather than a guess.
        assert_eq!(plan(&tab("soon", vec![row("2026-12-03T20:30:00.000Z", RsvpStatus::Yes, EventPhase::Upcoming)])).wake_in, None);
    }

    /// A list whose clock moves with real time, from a fixed start.
    struct Fake {
        signed_in: AtomicBool,
        start_in_ms: Mutex<Option<i64>>,
        t0: std::time::Instant,
        reads: AtomicUsize,
    }

    impl EventSource for Fake {
        fn events(&self) -> Option<EventsTab> {
            self.reads.fetch_add(1, SeqCst);
            let base = iso_ms(NOW).unwrap();
            let now = base + self.t0.elapsed().as_millis() as i64;
            let fmt = |ms: i64| {
                let secs = ms.div_euclid(1000);
                let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
                format!("2026-12-03T{h:02}:{m:02}:{s:02}.{:03}Z", ms.rem_euclid(1000))
            };
            let events = self
                .start_in_ms
                .lock()
                .unwrap()
                .map(|d| vec![row(&fmt(base + d), RsvpStatus::Yes, EventPhase::Upcoming)])
                .unwrap_or_default();
            Some(tab(&fmt(now), events))
        }
        fn signed_in(&self) -> bool {
            self.signed_in.load(SeqCst)
        }
    }

    fn fake(start_in_ms: Option<i64>) -> Arc<Fake> {
        Arc::new(Fake {
            signed_in: AtomicBool::new(true),
            start_in_ms: Mutex::new(start_in_ms),
            t0: std::time::Instant::now(),
            reads: AtomicUsize::new(0),
        })
    }

    fn clock(src: Arc<Fake>, enabled: Arc<AtomicBool>, dues: Arc<AtomicUsize>) -> EventClock {
        EventClock::new(src, &crate::asop::Client::for_loopback(1), move || enabled.load(SeqCst), move || {
            dues.fetch_add(1, SeqCst);
        })
    }

    #[test]
    fn timer_fires_when_due_then_stops_with_nothing_ahead() {
        // The window opens ~1 s from now (start = 15 min + 1 s ahead).
        let src = fake(Some(LEAD.as_millis() as i64 + 1000));
        let dues = Arc::new(AtomicUsize::new(0));
        let c = clock(src.clone(), Arc::new(AtomicBool::new(true)), dues.clone());
        c.refresh();
        assert_eq!(dues.load(SeqCst), 0, "not due yet");
        assert!(c.armed() && c.live_threads() == 1, "one timer while an event is ahead");
        assert!(eventually(Duration::from_secs(8), || dues.load(SeqCst) == 1), "fired at the window");
        assert!(eventually(Duration::from_secs(2), || c.live_threads() == 0), "nothing ahead: no thread");
        assert_eq!(src.reads.load(SeqCst), 2, "one read to arm, one when it fired");
    }

    #[test]
    fn no_events_no_thread_and_switch_or_sign_out_stop_it() {
        let dues = Arc::new(AtomicUsize::new(0));
        // Nothing signed up: no thread at all.
        let c = clock(fake(None), Arc::new(AtomicBool::new(true)), dues.clone());
        c.refresh();
        assert_eq!(c.live_threads(), 0);

        // Armed, then the Events switch goes off.
        let on = Arc::new(AtomicBool::new(true));
        let src = fake(Some(2 * 60 * 60 * 1000));
        let c = clock(src.clone(), on.clone(), dues.clone());
        c.refresh();
        assert_eq!(c.live_threads(), 1);
        on.store(false, SeqCst);
        c.refresh();
        assert_eq!(c.live_threads(), 0, "switch off stops it");
        assert_eq!(src.reads.load(SeqCst), 1, "switch off reads nothing");

        // Armed, then signed out.
        on.store(true, SeqCst);
        c.refresh();
        assert_eq!(c.live_threads(), 1);
        src.signed_in.store(false, SeqCst);
        c.refresh();
        assert_eq!(c.live_threads(), 0, "sign-out stops it");
        assert_eq!(dues.load(SeqCst), 0);
    }

    #[test]
    fn dropping_the_clock_ends_its_thread() {
        let c = clock(fake(Some(2 * 60 * 60 * 1000)), Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
        c.refresh();
        let live = c.inner.live.clone();
        assert_eq!(live.load(SeqCst), 1);
        drop(c);
        assert!(eventually(Duration::from_secs(2), || live.load(SeqCst) == 0));
    }
}
