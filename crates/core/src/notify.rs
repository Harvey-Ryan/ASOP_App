//! The ONE notification hub: every area's alerts go through here to a
//! [`Sink`]: Windows toasts in the app ([`crate::toast`]) and, through
//! [`Fanout`], the in-game overlay's banner ([`crate::overlay::BannerSink`]).
//!
//! Driven by the alert stream, never by polling: a stream notice says which
//! kinds changed (`events`, `loot`, `help`, `party`); [`Hub::wanted`] turns
//! that into the fetches whose alerts are switched on, and [`Hub::run`] does
//! one fetch, coalescing a burst of notices into at most one more fetch.
//! The party heartbeat's answers come in through [`Hub::party_toasts`].
//!
//! Switches ([`Alerts`], one per area): SOS calls (`sos`) are on by default
//! and work with every other switch off; switching `sos` off silences them.
//! Jobs, market (except `trade.request` alerts that come with an
//! events/loot fetch), roles and org notices have no live signal from ASOP
//! yet, so they cannot alert without polling, which the app does not do.
//!
//! What a toast may say: only what the window shows anyway (names, the kind
//! of help, star system and place, event or item titles). Never a Discord
//! id, a token, a game server id, an in-game name or vitals.

use crate::contract::{Alert, AlertKind, Help, PartyAskKind, PartyState};
use crate::settings::{plain_id, Alerts, Area};
use crate::sos::{kind_label, seconds_left, Sos};
use crate::stream::{Notice, NoticeKind};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

/// One notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    /// Dedupe key (one toast per key per sign-in).
    pub tag: String,
    /// The area whose switch allowed it.
    pub area: Area,
    /// First line.
    pub title: String,
    /// Second line.
    pub body: String,
    /// The view a click opens.
    pub open: &'static str,
    /// An SOS call id: the toast gets an "On my way" button.
    pub on_my_way: Option<String>,
}

/// Where toasts go.
pub trait Sink: Send + Sync {
    /// Show one toast.
    fn show(&self, t: &Toast);
}

/// Several sinks as one: every toast goes to each, in order (toasts, then
/// the overlay banner).
pub struct Fanout(pub Vec<Arc<dyn Sink>>);

impl Sink for Fanout {
    fn show(&self, t: &Toast) {
        for s in &self.0 {
            s.show(t);
        }
    }
}

/// A fetch the hub can make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fetch {
    /// `GET /desktop/alerts` (event starting, trade request, loot open).
    Alerts,
    /// `GET /desktop/help`.
    Help,
    /// `GET /desktop/party` (also starts or stops the heartbeat).
    Party,
}

/// Views a toast click may open.
pub const VIEWS: [&str; 9] = ["home", "events", "jobs", "market", "loot", "notices", "settings", "sos", "party"];

/// What a click on a toast (or one of its buttons) asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activation {
    /// Open the window on this view.
    Open(&'static str),
    /// Say "on my way" to this call, then open the SOS view.
    OnMyWay(String),
}

/// Parse a toast's activation argument (`open:<view>`, `onit:<call id>`).
/// Anything else is ignored.
pub fn parse_activation(s: &str) -> Option<Activation> {
    if let Some(v) = s.strip_prefix("open:") {
        return VIEWS.iter().find(|x| **x == v).map(|v| Activation::Open(v));
    }
    s.strip_prefix("onit:").filter(|id| plain_id(id)).map(|id| Activation::OnMyWay(id.to_owned()))
}

/// Escape text for XML (element text and attribute values).
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `s` cut to `n` characters, with an ellipsis if it was longer.
pub(crate) fn short(s: &str, n: usize) -> String {
    let mut t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        t.push('…');
    }
    t
}

/// The Windows toast XML for a toast. SOS toasts use the `reminder`
/// scenario (they stay until dismissed) and carry "On my way" and "Open".
pub fn toast_xml(t: &Toast) -> String {
    let open = format!("open:{}", t.open);
    let mut x = String::new();
    let scenario = if t.on_my_way.is_some() { r#" scenario="reminder""# } else { "" };
    x.push_str(&format!(r#"<toast launch="{}" activationType="foreground"{scenario}>"#, xml_escape(&open)));
    x.push_str(r#"<visual><binding template="ToastGeneric">"#);
    x.push_str(&format!("<text>{}</text><text>{}</text>", xml_escape(&short(&t.title, 120)), xml_escape(&short(&t.body, 200))));
    x.push_str("</binding></visual>");
    if let Some(id) = &t.on_my_way {
        x.push_str(&format!(
            r#"<actions><action content="On my way" arguments="{}" activationType="foreground"/><action content="Open" arguments="{}" activationType="foreground"/></actions>"#,
            xml_escape(&format!("onit:{id}")),
            xml_escape(&open)
        ));
    }
    x.push_str("</toast>");
    x
}

/// Most dedupe keys kept (oldest forgotten first).
const SEEN_MAX: usize = 512;

#[derive(Default)]
struct HubState {
    seen: HashSet<String>,
    order: VecDeque<String>,
    /// Fetches running; `true` = another notice came meanwhile.
    running: HashMap<Fetch, bool>,
}

type SwitchFn = Arc<dyn Fn() -> Alerts + Send + Sync>;

/// The notification hub.
pub struct Hub {
    sink: Arc<dyn Sink>,
    switches: SwitchFn,
    st: Mutex<HubState>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub").finish_non_exhaustive()
    }
}

impl Hub {
    /// A hub; starts nothing. `switches` reads the current alert switches.
    pub fn new(sink: Arc<dyn Sink>, switches: impl Fn() -> Alerts + Send + Sync + 'static) -> Self {
        Self { sink, switches: Arc::new(switches), st: Mutex::new(HubState::default()) }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The fetches a stream notice calls for, given the switches. The party
    /// is always fetched on a party notice (the heartbeat must follow it,
    /// alerting or not).
    pub fn wanted(&self, n: &Notice) -> Vec<Fetch> {
        let a = (self.switches)();
        let all = n.kinds.is_empty();
        let has = |k: NoticeKind| all || n.kinds.contains(&k);
        let mut out = Vec::new();
        if (has(NoticeKind::Events) || has(NoticeKind::Loot)) && (a.events || a.loot || a.market) {
            out.push(Fetch::Alerts);
        }
        if has(NoticeKind::Help) && (a.sos || a.allies) {
            out.push(Fetch::Help);
        }
        if has(NoticeKind::Party) {
            out.push(Fetch::Party);
        }
        out
    }

    /// Run one fetch and show its toasts. If the same fetch is already
    /// running, mark it to run once more when it ends and return at once.
    pub fn run(&self, f: Fetch, sos: &Sos) {
        {
            let mut st = self.lock();
            if let Some(again) = st.running.get_mut(&f) {
                *again = true;
                return;
            }
            st.running.insert(f, false);
        }
        loop {
            let toasts = match f {
                Fetch::Alerts => sos.source().alerts().map(|a| self.alert_toasts(&a.data)).unwrap_or_default(),
                Fetch::Help => sos.help_for_hub().map(|h| self.help_toasts(&h)).unwrap_or_default(),
                Fetch::Party => sos.party_for_hub().map(|p| self.party_toasts(&p)).unwrap_or_default(),
            };
            for t in &toasts {
                self.sink.show(t);
            }
            let mut st = self.lock();
            if st.running.get(&f) == Some(&true) {
                st.running.insert(f, false);
            } else {
                st.running.remove(&f);
                break;
            }
        }
    }

    /// Forget what was shown (sign-out).
    pub fn clear(&self) {
        let mut st = self.lock();
        st.seen.clear();
        st.order.clear();
    }

    /// Show these toasts (the party heartbeat's answers come in here).
    pub fn show_all(&self, toasts: &[Toast]) {
        for t in toasts {
            self.sink.show(t);
        }
    }

    /// True the first time `tag` is seen.
    fn first(&self, tag: &str) -> bool {
        let mut st = self.lock();
        if st.seen.contains(tag) {
            return false;
        }
        st.seen.insert(tag.to_owned());
        st.order.push_back(tag.to_owned());
        while st.order.len() > SEEN_MAX {
            if let Some(old) = st.order.pop_front() {
                st.seen.remove(&old);
            }
        }
        true
    }

    /// Toasts for a help answer: each open call of someone else, once; and
    /// each new helper on the player's own call. Needs the `sos` switch.
    pub fn help_toasts(&self, h: &Help) -> Vec<Toast> {
        let a = (self.switches)();
        let mut out = Vec::new();
        for c in h.calls.iter().filter(|c| !c.mine && c.closed_at.is_none() && plain_id(&c.id)) {
            // ASOP shows org mates' calls only. When it adds allies' calls
            // (a server change), those go by `a.allies` instead.
            let allowed = a.sos;
            if !allowed || !self.first(&format!("help:{}", c.id)) {
                continue;
            }
            let place = [c.system.as_str(), c.place.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
            let mut body = if place.is_empty() { "Place not given".to_owned() } else { place };
            if !c.ship.is_empty() {
                body.push_str(&format!(" · {}", c.ship));
            }
            if let Some(s) = seconds_left(&c.expires_at, &h.server_now) {
                body.push_str(&format!(" · closes in {} min", (s + 59) / 60));
            }
            out.push(Toast {
                tag: format!("help:{}", c.id),
                area: Area::Sos,
                title: format!("SOS: {} needs {}", c.username, kind_label(c.kind).to_lowercase()),
                body,
                open: "sos",
                on_my_way: (!c.im_on_it).then(|| c.id.clone()),
            });
        }
        if let Some(mine) = h.mine.as_ref().filter(|_| a.sos) {
            for o in &mine.on_it {
                if self.first(&format!("onit:{}:{}:{}", mine.id, o.username, o.at)) {
                    out.push(Toast {
                        tag: format!("onit:{}", mine.id),
                        area: Area::Sos,
                        title: format!("{} is on the way", o.username),
                        body: "Answering your SOS.".into(),
                        open: "sos",
                        on_my_way: None,
                    });
                }
            }
        }
        out
    }

    /// Toasts for a party answer: invites and join requests (once each), and
    /// the one-time notes. Needs the `party` switch.
    pub fn party_toasts(&self, ps: &PartyState) -> Vec<Toast> {
        if !(self.switches)().party {
            return Vec::new();
        }
        let mut out = Vec::new();
        for ask in ps.asks.iter().filter(|a| plain_id(&a.id)) {
            let (title, body) = match ask.kind {
                PartyAskKind::Invite => (format!("{} invited you to their party", ask.from_name), "Open Party to accept or decline."),
                PartyAskKind::Request => (format!("{} asks to join your party", ask.from_name), "Open Party to let them in or not."),
                PartyAskKind::Yes => (format!("{} let you in", ask.from_name), "You are in the party now."),
                PartyAskKind::No => (format!("{} said no", ask.from_name), "Not this time."),
                PartyAskKind::Out => ("You were taken out of the party".to_owned(), "You can join another party."),
                PartyAskKind::Ended => ("The party has ended".to_owned(), "You can make or join another party."),
                PartyAskKind::Unknown => continue,
            };
            if self.first(&format!("ask:{}", ask.id)) {
                out.push(Toast { tag: format!("ask:{}", ask.id), area: Area::Party, title, body: body.into(), open: "party", on_my_way: None });
            }
        }
        out
    }

    /// Toasts for `GET /desktop/alerts`, each by its area's switch.
    pub fn alert_toasts(&self, list: &[Alert]) -> Vec<Toast> {
        let a = (self.switches)();
        let mut out = Vec::new();
        for al in list {
            let (area, open) = match al.kind {
                AlertKind::EventStarting => (Area::Events, "events"),
                AlertKind::TradeRequest => (Area::Market, "market"),
                AlertKind::LootOpen => (Area::Loot, "loot"),
                AlertKind::Unknown => continue,
            };
            if !a.get(area) || !self.first(&format!("alert:{}", al.id)) {
                continue;
            }
            out.push(Toast { tag: format!("alert:{}", al.id), area, title: short(&al.title, 120), body: short(&al.body, 200), open, on_my_way: None });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::party::tests::{env, fast, signed_in, state, M1, M2};
    use crate::party::Party;
    use crate::presence::GameInfo;
    use crate::sos::tests::{call, help};
    use crate::sos::SosConfig;
    use crate::testutil::{eventually, Reply};
    use std::time::Duration;

    #[derive(Default)]
    struct Shown(Mutex<Vec<Toast>>);
    impl Sink for Shown {
        fn show(&self, t: &Toast) {
            self.0.lock().unwrap().push(t.clone());
        }
    }

    fn off() -> Alerts {
        Alerts { events: false, jobs: false, market: false, loot: false, roles: false, notices: false, sos: false, party: false, allies: false }
    }

    fn hub(a: Alerts) -> (Hub, Arc<Shown>) {
        let shown = Arc::new(Shown::default());
        (Hub::new(shown.clone(), move || a), shown)
    }

    fn h(json: &str) -> Help {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn sos_alerts_with_every_other_switch_off_and_not_when_sos_is_off() {
        let help = h(&help(None, &[call("c2", false, true), call("c3", false, false)]));
        let (hb, _) = hub(Alerts { sos: true, ..off() });
        let t = hb.help_toasts(&help);
        assert_eq!(t.len(), 1, "one open call of someone else");
        assert_eq!(t[0].title, "SOS: Wing needs medic");
        assert_eq!(t[0].body, "Stanton · Daymar · Cutlass Red · closes in 25 min");
        assert_eq!((t[0].area, t[0].open, t[0].on_my_way.as_deref()), (Area::Sos, "sos", Some("c2")));
        assert!(hb.help_toasts(&help).is_empty(), "once per call");
        assert_eq!(hb.wanted(&Notice { kinds: vec![NoticeKind::Help] }), [Fetch::Help]);
        // Everything else on, SOS off: silent, and no fetch for help.
        let (hb, _) = hub(Alerts { sos: false, allies: false, ..Alerts { events: true, jobs: true, market: true, loot: true, roles: true, notices: true, ..off() } });
        assert!(hb.help_toasts(&help).is_empty());
        assert!(hb.wanted(&Notice { kinds: vec![NoticeKind::Help] }).is_empty());
        // Defaults: SOS on.
        let (hb, _) = hub(Alerts::default());
        assert_eq!(hb.help_toasts(&help).len(), 1);
    }

    #[test]
    fn helpers_on_my_call_alert_once_each() {
        let help = h(&help(Some(&call("c1", true, true)), &[]));
        let (hb, _) = hub(Alerts { sos: true, ..off() });
        let t = hb.help_toasts(&help);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].title, "Toad is on the way");
        assert!(hb.help_toasts(&help).is_empty());
        hb.clear();
        assert_eq!(hb.help_toasts(&help).len(), 1, "sign-out forgets");
    }

    #[test]
    fn each_area_follows_its_switch() {
        let alert = |kind: &str, id: &str| {
            serde_json::from_value::<Alert>(serde_json::json!({"id":id,"kind":kind,"title":"Op starts","body":"In 10 min","guildId":"g1","at":"x","expiresAt":"y","url":"https://asop.f919.org/x"})).unwrap()
        };
        let list = [alert("event.starting", "a1"), alert("trade.request", "a2"), alert("loot.open", "a3"), alert("future.kind", "a4")];
        let (hb, _) = hub(Alerts { events: true, ..off() });
        let t = hb.alert_toasts(&list);
        assert_eq!(t.iter().map(|x| x.open).collect::<Vec<_>>(), ["events"]);
        assert!(!format!("{t:?}").contains("https"), "no links in toasts");
        let (hb, _) = hub(Alerts { market: true, loot: true, ..off() });
        assert_eq!(hb.alert_toasts(&list).iter().map(|x| x.open).collect::<Vec<_>>(), ["market", "loot"]);
        let (hb, _) = hub(off());
        assert!(hb.alert_toasts(&list).is_empty());
        let n = |k: Vec<NoticeKind>| Notice { kinds: k };
        assert!(hb.wanted(&n(vec![NoticeKind::Events])).is_empty(), "all off: no alerts fetch");
        assert_eq!(hb.wanted(&n(vec![NoticeKind::Party])), [Fetch::Party], "the beat follows party notices even with alerts off");
        let (hb, _) = hub(Alerts::default());
        assert_eq!(hb.wanted(&n(vec![])), [Fetch::Alerts, Fetch::Help, Fetch::Party], "empty kinds = everything");
        assert_eq!(hb.wanted(&n(vec![NoticeKind::Loot])), [Fetch::Alerts]);
        // Party asks.
        let ps: PartyState = serde_json::from_str(&state(false, 5000)).unwrap();
        let (hb, _) = hub(Alerts { party: true, ..off() });
        let t = hb.party_toasts(&ps);
        assert_eq!(t.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Wing invited you to their party", "Wing let you in"]);
        assert!(hb.party_toasts(&ps).is_empty());
        let (hb, _) = hub(Alerts { sos: true, ..off() });
        assert!(hb.party_toasts(&ps).is_empty(), "party switch off");
    }

    #[test]
    fn toasts_never_carry_ids_tokens_shards_handles_or_vitals() {
        let help = h(&help(Some(&call("c1", true, true)), &[call("c2", false, true)]));
        let ps: PartyState = serde_json::from_str(&state(true, 5000)).unwrap();
        let (hb, _) = hub(Alerts::default());
        let mut all = hb.help_toasts(&help);
        all.extend(hb.party_toasts(&ps));
        assert!(all.len() >= 3);
        for t in &all {
            let text = format!("{t:?} {}", toast_xml(t));
            for leak in [M1, M2, FAKE, "asopd_", "pub_euw1b", "Wing_Pilot", "health", "oxygen", "vitals", "12", "40"] {
                assert!(!text.contains(leak), "{leak} in {text}");
            }
        }
    }

    #[test]
    fn toast_xml_is_escaped_and_activation_is_checked() {
        let t = Toast {
            tag: "help:c1".into(),
            area: Area::Sos,
            title: r#"SOS: <b>"Bob" & 'co'</b>"#.into(),
            body: "line\u{7}two".into(),
            open: "sos",
            on_my_way: Some("c1".into()),
        };
        let x = toast_xml(&t);
        assert!(x.contains("SOS: &lt;b&gt;&quot;Bob&quot; &amp; &apos;co&apos;&lt;/b&gt;"), "{x}");
        assert!(x.contains("line two"));
        assert!(x.contains(r#"arguments="onit:c1""#) && x.contains(r#"launch="open:sos""#) && x.contains(r#"scenario="reminder""#));
        assert_eq!(x.matches('<').count(), x.matches('>').count());
        let plain = toast_xml(&Toast { on_my_way: None, ..t });
        assert!(!plain.contains("<actions>") && !plain.contains("scenario"));
        assert_eq!(parse_activation("open:party"), Some(Activation::Open("party")));
        assert_eq!(parse_activation("onit:c_1-2"), Some(Activation::OnMyWay("c_1-2".into())));
        for bad in ["", "open:", "open:evil", "open:sos/../x", "onit:", "onit:../me", "onit:a b", "run:calc", "onit:c1\"x"] {
            assert_eq!(parse_activation(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn hub_fetches_on_notices_and_drives_the_party_beat() {
        let (mock, s) = signed_in(vec![
            Reply::json(200, &env(&help(None, &[call("c2", false, true)]))),
            Reply::json(200, &env(&state(true, 5000))),
        ]);
        mock.set_fallback(Reply::json(200, &env(&state(false, 5000))));
        let party = Party::new(Some(s.clone()), || false, |_| {}, fast());
        let sos = Sos::new(Arc::new(s.clone()), GameInfo::default, party, Some(&s), SosConfig::default());
        let (hb, shown) = hub(Alerts { sos: true, party: true, ..off() });
        for f in hb.wanted(&Notice { kinds: vec![NoticeKind::Help, NoticeKind::Party] }) {
            hb.run(f, &sos);
        }
        let titles: Vec<String> = shown.0.lock().unwrap().iter().map(|t| t.title.clone()).collect();
        assert_eq!(titles, ["SOS: Wing needs medic", "Wing invited you to their party", "Wing let you in"]);
        // The party fetch started the beat; the next beat says "no party".
        assert!(eventually(Duration::from_secs(5), || sos.party().live_threads() == 0));
        assert!(sos.party().beats() >= 1);
        let lines: Vec<String> = mock.requests().iter().skip(1).map(|r| r.lines().next().unwrap().to_owned()).collect();
        assert_eq!(lines[..2], ["GET /api/desktop/help HTTP/1.1".to_owned(), "GET /api/desktop/party HTTP/1.1".to_owned()]);
    }

    #[test]
    fn a_burst_of_notices_runs_at_most_one_more_fetch() {
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&help(None, &[]))));
        let sos = Arc::new(Sos::new(Arc::new(s.clone()), GameInfo::default, Party::new(None, || false, |_| {}, fast()), Some(&s), SosConfig::default()));
        let (hb, _) = hub(Alerts::default());
        let hb = Arc::new(hb);
        // Mark Help as running, then send 10 notices: they collapse into one rerun.
        hb.lock().running.insert(Fetch::Help, false);
        for _ in 0..10 {
            hb.run(Fetch::Help, &sos);
        }
        assert_eq!(mock.connections(), 1, "notices during a fetch started no fetch");
        assert_eq!(hb.lock().running.get(&Fetch::Help), Some(&true));
        hb.lock().running.remove(&Fetch::Help);
        hb.run(Fetch::Help, &sos);
        assert_eq!(mock.connections(), 2);
        assert!(hb.lock().running.is_empty());
    }
}
