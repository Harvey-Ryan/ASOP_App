//! Parties: players flying together (ASOP `docs/features/desktop/parties.md`,
//! v1.75.0, behind ASOP's `DESKTOP_PARTIES=on`).
//!
//! The ONE periodic timer the app may run lives here: while the player is in
//! a party, ONE beat thread sends `PUT /desktop/party/beat` every `beatMs`
//! (ASOP's `PARTY_BEAT_MS`, 5 s; clamped to [`PartyConfig::min_beat`] ..
//! [`PartyConfig::max_beat`]). Not in a party = no thread. The thread stops
//! at once (its own HTTP agent is shut, a beat in flight is cut) when:
//! - a party answer (any write, a fetch or a beat) says the player is in no
//!   party (left, ended, taken out);
//! - the session signs out (status listener) or ASOP answers 401;
//! - ASOP answers `not_enabled` or `missing_scope` to a beat;
//! - [`Party::stop`] is called (app quit).
//!
//! A beat carries only `away` (the game is not running). No vitals before
//! Phase 4 and no `since` (crew calls are not shown yet, so none are asked
//! for). [`Party::live_threads`] counts the beat thread for tests.
//!
//! The window never sees a Discord id: members are named by a per-process
//! reference ([`Party::member_ref`]) that only this module can map back.

use crate::asop::ApiError;
use crate::contract::{MemberState, PartyAskKind, PartyState};
use crate::session::Session;
use crate::settings::plain_id;
use crate::stream::Worker;
use serde::Serialize;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// Timings.
#[derive(Debug, Clone, Copy)]
pub struct PartyConfig {
    /// Shortest beat interval (ASOP's `PARTY_BEAT_MS` is 5 s).
    pub min_beat: Duration,
    /// Longest beat interval (ASOP counts a member gone after 45 s).
    pub max_beat: Duration,
    /// Extra wait after a 429.
    pub rate_limited: Duration,
}

impl Default for PartyConfig {
    fn default() -> Self {
        Self { min_beat: Duration::from_secs(5), max_beat: Duration::from_secs(30), rate_limited: Duration::from_secs(30) }
    }
}

type StateFn = Arc<dyn Fn(&PartyState) + Send + Sync>;
type AwayFn = Arc<dyn Fn() -> bool + Send + Sync>;

struct BState {
    worker: Option<Worker>,
    /// Bumped by every start and stop, so an old worker never clears a new one.
    gen: u64,
    interval: Duration,
    /// The last party answer (to map member references back to ids).
    last: Option<PartyState>,
}

struct BInner {
    session: Option<Session>,
    away: AwayFn,
    on_beat: StateFn,
    cfg: PartyConfig,
    state: Mutex<BState>,
    live: Arc<AtomicUsize>,
    beats: AtomicUsize,
    refs: RandomState,
}

impl BInner {
    fn lock(&self) -> MutexGuard<'_, BState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn interval_for(&self, beat_ms: i64) -> Duration {
        let ms = u64::try_from(beat_ms).unwrap_or(0);
        Duration::from_millis(ms).clamp(self.cfg.min_beat, self.cfg.max_beat)
    }
}

/// The party service. Cheap to clone (shared).
#[derive(Clone)]
pub struct Party {
    inner: Arc<BInner>,
}

impl std::fmt::Debug for Party {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Party").field("live_threads", &self.live_threads()).finish_non_exhaustive()
    }
}

impl Party {
    /// A party service; starts nothing. `session` is `None` in the CI demo
    /// build (no beats at all). `away` says whether the game is closed;
    /// `on_beat` gets every beat answer (on the beat thread).
    pub fn new(
        session: Option<Session>,
        away: impl Fn() -> bool + Send + Sync + 'static,
        on_beat: impl Fn(&PartyState) + Send + Sync + 'static,
        cfg: PartyConfig,
    ) -> Self {
        let p = Self {
            inner: Arc::new(BInner {
                session: session.clone(),
                away: Arc::new(away),
                on_beat: Arc::new(on_beat),
                cfg,
                state: Mutex::new(BState { worker: None, gen: 0, interval: cfg.min_beat, last: None }),
                live: Arc::new(AtomicUsize::new(0)),
                beats: AtomicUsize::new(0),
                refs: RandomState::new(),
            }),
        };
        if let Some(s) = session {
            let weak = Arc::downgrade(&p.inner);
            s.add_status_listener(move |_| {
                if let Some(i) = weak.upgrade() {
                    let signed_in = i.session.as_ref().is_some_and(Session::is_signed_in);
                    if !signed_in {
                        Party { inner: i }.stop();
                    }
                }
            });
            // Signing out leaves the party first (the token still works), so
            // mates don't see a member who has gone. Only while in a party:
            // the heartbeat runs exactly then.
            let weak = Arc::downgrade(&p.inner);
            s.add_before_sign_out(move |session| {
                let Some(i) = weak.upgrade() else { return };
                let party = Party { inner: i };
                if party.beating() {
                    party.stop();
                    let _ = session.call(|c, t| c.party_leave(t));
                }
            });
        }
        p
    }

    /// Beat threads alive (1 only while in a party).
    pub fn live_threads(&self) -> usize {
        self.inner.live.load(SeqCst)
    }

    /// Beats ASOP answered so far.
    pub fn beats(&self) -> usize {
        self.inner.beats.load(SeqCst)
    }

    /// Whether the heartbeat runs.
    pub fn beating(&self) -> bool {
        self.inner.lock().worker.is_some()
    }

    /// Take in a party answer (a fetch or a write): remember it, and start
    /// the heartbeat if the player is in a party, else stop it.
    pub fn sync(&self, ps: &PartyState) {
        let old = {
            let mut st = self.inner.lock();
            st.last = Some(ps.clone());
            st.interval = self.inner.interval_for(ps.beat_ms);
            if ps.party.is_some() {
                if st.worker.is_none() {
                    self.spawn(&mut st);
                }
                None
            } else {
                st.gen += 1;
                st.worker.take()
            }
        };
        if let Some(w) = old {
            w.halt();
        }
    }

    /// Stop the heartbeat and forget the party (sign-out, app quit).
    pub fn stop(&self) {
        let old = {
            let mut st = self.inner.lock();
            st.gen += 1;
            st.last = None;
            st.worker.take()
        };
        if let Some(w) = old {
            w.halt();
        }
    }

    /// The reference the window uses for a member (never the Discord id).
    pub fn member_ref(&self, discord_id: &str) -> String {
        format!("m{:016x}", self.inner.refs.hash_one(discord_id))
    }

    /// The Discord id behind a member reference, from the last answer.
    pub(crate) fn resolve(&self, member: &str) -> Option<String> {
        let st = self.inner.lock();
        let party = st.last.as_ref()?.party.as_ref()?;
        party
            .members
            .iter()
            .map(|m| &m.discord_id)
            .find(|id| self.member_ref(id) == member && plain_id(id))
            .cloned()
    }

    /// Start the beat thread (state lock held by the caller).
    fn spawn(&self, st: &mut BState) {
        let Some(session) = self.inner.session.as_ref().filter(|s| s.is_signed_in()) else { return };
        st.gen += 1;
        let gen = st.gen;
        let caller = session.caller();
        let weak: Weak<BInner> = Arc::downgrade(&self.inner);
        let client = caller.client().clone();
        let worker = Worker::spawn("asop-party-beat", &client, &self.inner.live, move |_client, stop| {
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let wait = inner.lock().interval;
                let (away, cfg) = (inner.away.clone(), inner.cfg);
                drop(inner);
                if stop.wait(wait) {
                    break;
                }
                let r = caller.call(|c, t| c.party_beat(t, away()));
                if stop.is_set() {
                    break;
                }
                let Some(inner) = weak.upgrade() else { return };
                match r {
                    Ok(ps) => {
                        inner.beats.fetch_add(1, SeqCst);
                        let in_party = ps.party.is_some();
                        {
                            let mut st = inner.lock();
                            if st.gen == gen {
                                st.interval = inner.interval_for(ps.beat_ms);
                                st.last = Some(ps.clone());
                            }
                        }
                        (inner.on_beat)(&ps);
                        if !in_party {
                            break;
                        }
                    }
                    // Signed out, switched off on ASOP, or a token without
                    // party:write: no point beating.
                    Err(ApiError::Unauthorized | ApiError::NotEnabled | ApiError::MissingScope) => break,
                    Err(ApiError::RateLimited) => {
                        if stop.wait(cfg.rate_limited) {
                            break;
                        }
                    }
                    // Network trouble: keep the beat; ASOP only drops a
                    // member after 15 minutes without one.
                    Err(_) => {}
                }
            }
            // Leaving on its own: clear our entry (dropping our own Worker
            // from this thread detaches it; it never joins itself).
            if let Some(inner) = weak.upgrade() {
                let me = {
                    let mut st = inner.lock();
                    if st.gen == gen { st.worker.take() } else { None }
                };
                drop(me);
            }
        });
        if let Ok(w) = worker {
            st.worker = Some(w);
        }
    }
}

// ── What the window gets ─────────────────────────────────────────────────────

/// The Party view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyPanel {
    /// `on`, `off` (ASOP has parties switched off), `scope` (sign in again).
    pub available: &'static str,
    /// The heartbeat runs.
    pub beating: bool,
    /// The player's party.
    pub party: Option<PartyBox>,
    /// Invites and join requests waiting for an answer.
    pub asks: Vec<AskItem>,
}

/// The player's party.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyBox {
    /// Join code as `ABC-DEF`.
    pub code: String,
    /// Private: joining asks the leader.
    pub private: bool,
    /// The player leads.
    pub you_lead: bool,
    /// Most members.
    pub max: i64,
    /// Squad letters.
    pub squads: Vec<String>,
    /// Members.
    pub members: Vec<MemberItem>,
}

/// One member (no Discord id, no vitals).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberItem {
    /// Reference for leader actions ([`Party::member_ref`]).
    pub member: String,
    /// Name.
    pub name: String,
    /// Squad letter or `""`.
    pub squad: String,
    /// Squad lead.
    pub squad_lead: bool,
    /// Party leader.
    pub leader: bool,
    /// The player.
    pub you: bool,
    /// Online, away or gone.
    pub state: MemberState,
    /// Minutes gone.
    pub gone_minutes: Option<i64>,
    /// Has an open SOS call.
    pub help: bool,
}

/// One invite or join request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskItem {
    /// Ask id (answer with it).
    pub id: String,
    /// `invite` or `request`.
    pub kind: PartyAskKind,
    /// Who.
    pub from_name: String,
    /// Runs out at.
    pub expires_at: String,
}

/// A stored code (`ABC123`) shown as `ABC-123`.
pub fn format_code(code: &str) -> String {
    if code.len() == 6 && code.is_ascii() {
        format!("{}-{}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

/// Letters and digits a code is made of (ASOP's `PARTY_CODE_CHARS`).
pub const CODE_CHARS: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// A typed code (any case, with or without the dash or spaces) as ASOP
/// stores it, else `None`.
pub fn parse_code(typed: &str) -> Option<String> {
    if typed.len() > 32 {
        return None;
    }
    let raw: String = typed.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    (raw.len() == 6 && raw.chars().all(|c| CODE_CHARS.contains(c))).then_some(raw)
}

impl Party {
    /// Shape a party answer for the window.
    pub fn panel(&self, ps: &PartyState, available: &'static str) -> PartyPanel {
        PartyPanel {
            available,
            beating: self.beating(),
            party: ps.party.as_ref().map(|p| PartyBox {
                code: format_code(&p.code),
                private: p.private,
                you_lead: p.you_lead,
                max: p.max,
                squads: p.squads.clone(),
                members: p
                    .members
                    .iter()
                    .map(|m| MemberItem {
                        member: self.member_ref(&m.discord_id),
                        name: m.username.clone(),
                        squad: m.squad.clone(),
                        squad_lead: m.squad_lead,
                        leader: m.leader,
                        you: m.you,
                        state: m.state,
                        gone_minutes: m.gone_minutes,
                        help: m.help,
                    })
                    .collect(),
            }),
            asks: ps
                .asks
                .iter()
                .filter(|a| matches!(a.kind, PartyAskKind::Invite | PartyAskKind::Request) && plain_id(&a.id))
                .map(|a| AskItem { id: a.id.clone(), kind: a.kind, from_name: a.from_name.clone(), expires_at: a.expires_at.clone() })
                .collect(),
        }
    }

    /// An empty panel (feature off, or not signed in yet).
    pub fn empty_panel(available: &'static str) -> PartyPanel {
        PartyPanel { available, beating: false, party: None, asks: Vec::new() }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::asop::Client;
    use crate::auth::tests::FAKE;
    use crate::auth::{MemoryStore, Token, TokenStore};
    use crate::testutil::{eventually, MockServer, Reply};

    pub(crate) const M1: &str = "1300000000000000001";
    pub(crate) const M2: &str = "1300000000000000002";

    /// A party answer; `in_party` false = no party.
    pub(crate) fn state(in_party: bool, beat_ms: i64) -> String {
        let party = if in_party {
            format!(
                r#"{{"code":"7K2QMX","private":false,"youLead":true,"leaderId":"{M1}","leadSquad":"","max":12,"squads":["A"],"members":[
                {{"discordId":"{M1}","username":"Toad","squad":"A","squadLead":true,"leader":true,"you":true,"state":"online","goneMinutes":null,"vitals":{{"health":40}},"vitalsAt":null,"help":false}},
                {{"discordId":"{M2}","username":"Wing","squad":"","squadLead":false,"leader":false,"you":false,"state":"away","goneMinutes":null,"vitals":null,"vitalsAt":null,"help":true}}]}}"#
            )
        } else {
            "null".into()
        };
        format!(
            r#"{{"serverNow":"2026-12-03T20:15:00.000Z","party":{party},"asks":[{{"id":"ask_1","kind":"invite","fromId":"{M2}","fromName":"Wing","at":"2026-12-03T20:14:00.000Z","expiresAt":"2026-12-03T20:16:00.000Z"}},{{"id":"ask_2","kind":"yes","fromId":"{M2}","fromName":"Wing","at":"x","expiresAt":"x"}}],"beatMs":{beat_ms},"events":[],"eventsTop":0}}"#
        )
    }

    pub(crate) fn env(s: &str) -> String {
        format!(r#"{{"success":true,"data":{s}}}"#)
    }

    pub(crate) fn fast() -> PartyConfig {
        PartyConfig { min_beat: Duration::from_millis(20), max_beat: Duration::from_millis(60), rate_limited: Duration::from_millis(100) }
    }

    /// A signed-in session on the mock; the first reply goes to the alert
    /// stream (403 ends it at once, keeping the session).
    pub(crate) fn signed_in(replies: Vec<Reply>) -> (MockServer, Session) {
        let mut script = vec![Reply::json(403, r#"{"success":false,"error":"x","code":"missing_scope"}"#)];
        script.extend(replies);
        let mock = MockServer::start(script);
        let store = MemoryStore::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let s = Session::new(Client::for_loopback(mock.port()), Box::new(store), |_| {});
        s.restore().unwrap();
        assert!(eventually(Duration::from_secs(5), || mock.connections() == 1));
        (mock, s)
    }

    fn ps(json: &str) -> PartyState {
        serde_json::from_str(json).unwrap()
    }

    fn beats_in(mock: &MockServer) -> usize {
        mock.requests().iter().filter(|r| r.starts_with("PUT /api/desktop/party/beat ")).count()
    }

    #[test]
    fn no_party_no_thread_and_no_request() {
        let (mock, s) = signed_in(vec![]);
        let p = Party::new(Some(s), || false, |_| {}, fast());
        p.sync(&ps(&state(false, 5000)));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(p.live_threads(), 0);
        assert!(!p.beating());
        assert_eq!(beats_in(&mock), 0);
    }

    #[test]
    fn beats_only_while_in_a_party_and_stop_when_the_answer_says_left() {
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&state(true, 5000))));
        let seen = Arc::new(AtomicUsize::new(0));
        let n = seen.clone();
        let p = Party::new(Some(s), || true, move |_| {
            n.fetch_add(1, SeqCst);
        }, fast());
        p.sync(&ps(&state(true, 5000)));
        assert_eq!(p.live_threads(), 1, "one beat thread in a party");
        assert!(eventually(Duration::from_secs(5), || p.beats() >= 3));
        assert!(seen.load(SeqCst) >= 3);
        // Each beat says away (game closed) and carries nothing else.
        let beat = mock.requests().into_iter().find(|r| r.starts_with("PUT /api/desktop/party/beat ")).unwrap();
        assert!(beat.ends_with(r#"{"away":true}"#), "{beat}");
        assert!(beat.contains(&format!("Bearer {FAKE}")));
        // ASOP now says: no party (taken out). The thread ends by itself.
        mock.set_fallback(Reply::json(200, &env(&state(false, 5000))));
        assert!(eventually(Duration::from_secs(5), || p.live_threads() == 0), "beat thread outlived the party");
        assert!(!p.beating());
        let n = beats_in(&mock);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(beats_in(&mock), n, "beating after the party ended");
    }

    #[test]
    fn leave_stops_the_thread_at_once() {
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&state(true, 5000))));
        let p = Party::new(Some(s), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        assert!(eventually(Duration::from_secs(5), || p.beats() >= 1));
        // A write answered "left": no party.
        p.sync(&ps(&state(false, 5000)));
        assert_eq!(p.live_threads(), 0, "sync(None) joins the thread before returning");
        let n = beats_in(&mock);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(beats_in(&mock), n);
    }

    fn leaves_in(mock: &MockServer) -> usize {
        mock.requests().iter().filter(|r| r.starts_with("POST /api/desktop/party/leave ")).count()
    }

    #[test]
    fn sign_out_leaves_the_party_only_when_in_one() {
        // In a party: sign-out sends one leave, before the token is revoked.
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&state(true, 5000))));
        let p = Party::new(Some(s.clone()), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        assert!(p.beating());
        s.sign_out().unwrap();
        assert_eq!(leaves_in(&mock), 1, "one leave on sign-out");
        let reqs = mock.requests();
        let leave = reqs.iter().position(|r| r.starts_with("POST /api/desktop/party/leave ")).unwrap();
        if let Some(revoke) = reqs.iter().position(|r| r.starts_with("POST /api/desktop/sign-out ")) {
            assert!(leave < revoke, "leave goes before the sign-out call");
        }
        assert_eq!(p.live_threads(), 0);

        // Not in a party: sign-out sends no leave.
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&state(false, 5000))));
        let _p = Party::new(Some(s.clone()), || false, |_| {}, fast());
        s.sign_out().unwrap();
        assert_eq!(leaves_in(&mock), 0, "no party, no leave");
    }

    #[test]
    fn sign_out_and_quit_stop_the_thread() {
        // Sign-out.
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(200, &env(&state(true, 5000))));
        let p = Party::new(Some(s.clone()), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        assert!(eventually(Duration::from_secs(5), || p.beats() >= 1));
        s.sign_out().unwrap();
        assert!(eventually(Duration::from_secs(2), || p.live_threads() == 0), "beating after sign-out");
        assert_eq!(s.live_threads(), 0);
        // Signed out: a party answer does not start beats.
        p.sync(&ps(&state(true, 5000)));
        assert_eq!(p.live_threads(), 0);
        assert!(p.resolve(&p.member_ref(M2)).is_some(), "the answer is still read");

        // Quit (Party::stop), with a beat hanging on the server: cut at once.
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::Drop);
        let p = Party::new(Some(s), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        std::thread::sleep(Duration::from_millis(150));
        let t0 = std::time::Instant::now();
        p.stop();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(p.live_threads(), 0);
        drop(mock);
    }

    #[test]
    fn errors_that_end_the_beat() {
        for (status, body) in [
            (404, r#"{"success":false,"error":"x","code":"not_enabled"}"#),
            (403, r#"{"success":false,"error":"x","code":"missing_scope"}"#),
        ] {
            let (mock, s) = signed_in(vec![]);
            mock.set_fallback(Reply::json(status, body));
            let p = Party::new(Some(s.clone()), || false, |_| {}, fast());
            p.sync(&ps(&state(true, 5000)));
            assert!(eventually(Duration::from_secs(5), || p.live_threads() == 0), "{status}");
            assert!(s.is_signed_in());
            assert_eq!(beats_in(&mock), 1, "{status}: retried a refused beat");
        }
        // 401 signs out and stops.
        let (mock, s) = signed_in(vec![]);
        mock.set_fallback(Reply::json(401, "{}"));
        let p = Party::new(Some(s.clone()), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        assert!(eventually(Duration::from_secs(5), || p.live_threads() == 0));
        assert!(!s.is_signed_in());
        // 429 slows down but keeps the beat; a network error keeps it too.
        let (mock, s) = signed_in(vec![Reply::json(429, "{}"), Reply::Drop]);
        mock.set_fallback(Reply::json(200, &env(&state(true, 5000))));
        let p = Party::new(Some(s), || false, |_| {}, fast());
        p.sync(&ps(&state(true, 5000)));
        assert!(eventually(Duration::from_secs(5), || p.beats() >= 1));
        assert_eq!(p.live_threads(), 1);
        p.stop();
        assert_eq!(p.live_threads(), 0);
        drop(mock);
    }

    #[test]
    fn interval_follows_asop_within_limits() {
        let p = Party::new(None, || false, |_| {}, PartyConfig::default());
        assert_eq!(p.inner.interval_for(5000), Duration::from_secs(5));
        assert_eq!(p.inner.interval_for(1), Duration::from_secs(5), "never faster than 5 s");
        assert_eq!(p.inner.interval_for(-3), Duration::from_secs(5));
        assert_eq!(p.inner.interval_for(600_000), Duration::from_secs(30), "never slower than 30 s");
        // No session (CI demo): a party answer never starts a thread.
        p.sync(&ps(&state(true, 5000)));
        assert_eq!(p.live_threads(), 0);
    }

    #[test]
    fn panel_hides_discord_ids_and_vitals() {
        let p = Party::new(None, || false, |_| {}, fast());
        let st = ps(&state(true, 5000));
        p.sync(&st);
        let panel = p.panel(&st, "on");
        let json = serde_json::to_string(&panel).unwrap();
        for leak in [M1, M2, "discordId", "vitals", "health", "fromId", "leaderId"] {
            assert!(!json.contains(leak), "{leak} in {json}");
        }
        let b = panel.party.as_ref().unwrap();
        assert_eq!(b.code, "7K2-QMX");
        assert_eq!(b.members.len(), 2);
        assert_eq!(panel.asks.len(), 1, "notes are not asks");
        // References map back to the id, only for members of the last answer.
        assert_eq!(p.resolve(&b.members[1].member).as_deref(), Some(M2));
        assert_ne!(b.members[0].member, b.members[1].member);
        assert_eq!(p.resolve("m0000000000000000"), None);
        assert_eq!(p.resolve(M2), None, "a raw id is not a reference");
    }

    #[test]
    fn codes() {
        assert_eq!(parse_code("7k2-qmx").as_deref(), Some("7K2QMX"));
        assert_eq!(parse_code(" 7K2 QMX ").as_deref(), Some("7K2QMX"));
        for bad in ["", "7K2-QM", "7K2-QMXX", "7K2-QM0", "OOOOOO", "11111I", "7K2/../", &"A".repeat(40)] {
            assert_eq!(parse_code(bad), None, "{bad:?}");
        }
        assert_eq!(format_code("7K2QMX"), "7K2-QMX");
    }
}
