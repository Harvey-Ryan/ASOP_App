//! Tests only: the app's types against the pinned contract
//! (`contract/openapi/`). Fails when ASOP's contract drifts in a way the app
//! would notice:
//! - a route the app calls is gone, changed method, or changed its scope;
//! - an answer lost or retyped a field the app reads, or made one nullable
//!   (checked by building a minimal and a full answer from each schema and
//!   reading it with the app's own type);
//! - an enum gained a value the app maps to `Unknown`;
//! - a request body the app sends no longer fits the schema;
//! - the pinned examples no longer parse.
//!
//! The pinned copy is also hashed (see `contract/README.md`), so any edit to
//! it is a deliberate, reviewed bump.

use crate::asop::ROUTES;
use crate::contract::*;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contract/openapi")
}

fn load(name: &str) -> Value {
    let p = dir().join(name);
    serde_json::from_slice(&std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

struct Docs {
    main: Value,
    tabs: Value,
}

impl Docs {
    fn new() -> Self {
        Self { main: load("desktop.json"), tabs: load("desktop-tabs.json") }
    }

    fn doc(&self, which: &str) -> &Value {
        if which == "tabs" { &self.tabs } else { &self.main }
    }

    /// Follow `$ref`s (local or into desktop-tabs.json). Returns the doc the
    /// target lives in and the target.
    fn deref<'a>(&'a self, mut which: &'static str, mut v: &'a Value) -> (&'static str, &'a Value) {
        while let Some(r) = v.get("$ref").and_then(|r| r.as_str()) {
            let (file, ptr) = r.split_once('#').expect("ref has #");
            if file == "desktop-tabs.json" {
                which = "tabs";
            } else {
                assert!(file.is_empty(), "unknown ref file {file}");
            }
            v = self.doc(which).pointer(ptr).unwrap_or_else(|| panic!("dangling $ref {r}"));
        }
        (which, v)
    }

    fn operation(&self, method: &str, path: &str) -> (&'static str, &Value) {
        let item = self.main["paths"].get(path).unwrap_or_else(|| panic!("contract lost path {path}"));
        let (which, item) = self.deref("main", item);
        let op = item.get(method).unwrap_or_else(|| panic!("contract lost {method} {path}"));
        (which, op)
    }

    fn ok_schema(&self, method: &str, path: &str) -> (&'static str, &Value) {
        let (which, op) = self.operation(method, path);
        let resp = op["responses"].get("200").unwrap_or_else(|| panic!("{method} {path}: no 200"));
        let (which, resp) = self.deref(which, resp);
        let schema = resp
            .pointer("/content/application~1json/schema")
            .unwrap_or_else(|| panic!("{method} {path}: 200 is not JSON"));
        (which, schema)
    }

    /// Build an instance of a schema. `full`: every property, non-null, one
    /// item per array. Otherwise: required properties only, `null` wherever
    /// allowed, empty arrays.
    fn make(&self, which: &'static str, s: &Value, full: bool) -> Value {
        let (which, s) = self.deref(which, s);
        if let Some(c) = s.get("const") {
            return c.clone();
        }
        if let Some(e) = s.get("enum").and_then(|e| e.as_array()) {
            let non_null: Vec<_> = e.iter().filter(|v| !v.is_null()).collect();
            if !full && e.iter().any(Value::is_null) {
                return Value::Null;
            }
            return if full { (*non_null.last().unwrap()).clone() } else { non_null[0].clone() };
        }
        if let Some(all) = s.get("allOf").and_then(|a| a.as_array()) {
            let mut out = Map::new();
            for part in all {
                if let Value::Object(m) = self.make(which, part, full) {
                    out.extend(m);
                }
            }
            return Value::Object(out);
        }
        if let Some(one) = s.get("oneOf").or_else(|| s.get("anyOf")).and_then(|a| a.as_array()) {
            let is_null = |v: &Value| self.deref(which, v).1.get("type") == Some(&json!("null"));
            if !full {
                if let Some(n) = one.iter().find(|v| is_null(v)) {
                    return self.make(which, n, full);
                }
            }
            let pick = one.iter().find(|v| !is_null(v)).unwrap_or(&one[0]);
            return self.make(which, pick, full);
        }
        let types: Vec<&str> = match s.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(a)) => a.iter().filter_map(|t| t.as_str()).collect(),
            None if s.get("properties").is_some() => vec!["object"],
            None => return json!("any"),
            _ => panic!("odd type in {s}"),
        };
        if !full && types.contains(&"null") {
            return Value::Null;
        }
        let t = types.iter().find(|t| **t != "null").copied().unwrap_or("null");
        match t {
            "null" => Value::Null,
            "string" => match s.get("format").and_then(|f| f.as_str()) {
                Some("date-time") => json!("2026-12-03T20:15:00.000Z"),
                _ => json!("s1"),
            },
            "integer" => json!(1),
            "number" => json!(1.5),
            "boolean" => json!(full),
            "array" => {
                if full {
                    json!([self.make(which, &s["items"], full)])
                } else {
                    json!([])
                }
            }
            "object" => {
                let required: Vec<&str> =
                    s.get("required").and_then(|r| r.as_array()).map(|r| r.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
                let mut out = Map::new();
                if let Some(Value::Object(props)) = s.get("properties") {
                    for (k, p) in props {
                        if full || required.contains(&k.as_str()) {
                            out.insert(k.clone(), self.make(which, p, full));
                        }
                    }
                }
                Value::Object(out)
            }
            other => panic!("unhandled type {other}"),
        }
    }

    /// The app's type must read both a minimal and a full answer.
    fn reads<T: DeserializeOwned>(&self, method: &str, path: &str) {
        let (which, schema) = self.ok_schema(method, path);
        for full in [false, true] {
            let v = self.make(which, schema, full);
            if let Err(e) = serde_json::from_value::<T>(v.clone()) {
                panic!("{method} {path} ({}): the app cannot read the contract's answer: {e}\n{v:#}", if full { "full" } else { "minimal" });
            }
        }
    }

    /// A request body the app sends must fit the operation's body schema.
    fn body_fits(&self, method: &str, path: &str, body: Value) {
        let (which, op) = self.operation(method, path);
        let schema = op.pointer("/requestBody/content/application~1json/schema").unwrap_or_else(|| panic!("{method} {path}: no JSON body"));
        let (_, schema) = self.deref(which, schema);
        let props = schema["properties"].as_object().unwrap();
        let body = body.as_object().unwrap().clone();
        for k in body.keys() {
            assert!(props.contains_key(k), "{method} {path}: contract has no body field {k}");
        }
        for r in schema.get("required").and_then(|r| r.as_array()).into_iter().flatten() {
            assert!(body.contains_key(r.as_str().unwrap()), "{method} {path}: app does not send required {r}");
        }
    }

    fn enum_values(&self, which: &'static str, ptr: &str) -> Vec<Value> {
        let s = self.doc(which).pointer(ptr).unwrap_or_else(|| panic!("contract lost {ptr}"));
        let (_, s) = self.deref(which, s);
        s["enum"].as_array().unwrap_or_else(|| panic!("{ptr} is not an enum")).iter().filter(|v| !v.is_null()).cloned().collect()
    }
}

#[test]
fn contract_version_is_pinned() {
    let d = Docs::new();
    assert_eq!(d.main["info"]["version"], "1.79.0");
    assert_eq!(d.main["components"]["securitySchemes"]["desktopToken"]["scheme"], "bearer");
}

#[test]
fn every_route_the_app_calls_exists_with_its_scope() {
    let d = Docs::new();
    for (method, path, scope) in ROUTES {
        let (_, op) = d.operation(method, path);
        let sec = op.get("security").and_then(|s| s.as_array()).unwrap_or_else(|| panic!("{method} {path}: no security"));
        match *scope {
            "-" => assert!(sec.is_empty(), "{method} {path} now needs a token"),
            "" => assert_eq!(sec, &vec![json!({"desktopToken": []})], "{method} {path}"),
            s => assert_eq!(sec, &vec![json!({"desktopToken": [s]})], "{method} {path} scope changed"),
        }
    }
}

#[test]
fn the_apps_types_read_every_answer() {
    let d = Docs::new();
    d.reads::<Envelope<DeviceLinkStart>>("post", "/desktop/device/start");
    d.reads::<Envelope<DeviceToken>>("post", "/desktop/device/token");
    d.reads::<Envelope<Me>>("get", "/desktop/me");
    d.reads::<Envelope<Vec<Guild>>>("get", "/desktop/guilds");
    d.reads::<OkAnswer>("post", "/desktop/sign-out");
    d.reads::<AlertsAnswer>("get", "/desktop/alerts");
    d.reads::<OkAnswer>("post", "/desktop/alerts/ack");
    d.reads::<Envelope<Presence>>("get", "/desktop/presence");
    d.reads::<Envelope<PresenceWritten>>("put", "/desktop/presence");
    d.reads::<Envelope<EventsTab>>("get", "/desktop/events");
    for p in ["/desktop/guilds/{guildId}/events/{eventId}/rsvp", "/desktop/guilds/{guildId}/events/{eventId}/waitlist"] {
        d.reads::<Envelope<WebsiteEvent>>("put", p);
        d.reads::<Envelope<WebsiteEvent>>("delete", p);
    }
    d.reads::<Envelope<JobsTab>>("get", "/desktop/jobs");
    d.reads::<Envelope<WriteData>>("post", "/desktop/guilds/{guildId}/jobs/{jobId}/take");
    d.reads::<Envelope<WriteData>>("post", "/desktop/guilds/{guildId}/jobs/{jobId}/leave");
    d.reads::<Envelope<TradesTab>>("get", "/desktop/trades");
    d.reads::<Envelope<LootTab>>("get", "/desktop/loot");
    d.reads::<Envelope<WriteData>>("post", "/desktop/guilds/{guildId}/loot/sessions/{sessionId}/pick");
    d.reads::<Envelope<Roles>>("get", "/desktop/roles");
    d.reads::<Envelope<OrgNotices>>("get", "/desktop/org-notices");
    d.reads::<Envelope<Help>>("get", "/desktop/help");
    d.reads::<Envelope<PartyState>>("get", "/desktop/party");
    d.reads::<Envelope<HelpOpened>>("post", "/desktop/help");
    d.reads::<Envelope<HelpUpdated>>("patch", "/desktop/help");
    d.reads::<Envelope<HelpCancelled>>("delete", "/desktop/help");
    d.reads::<Envelope<HelpCall>>("post", "/desktop/help/{id}/onit");
    d.reads::<Envelope<PartyState>>("put", "/desktop/party/beat");
    for (m, p) in [
        ("post", "/desktop/party"),
        ("patch", "/desktop/party"),
        ("post", "/desktop/party/join"),
        ("post", "/desktop/party/leave"),
        ("post", "/desktop/party/end"),
        ("patch", "/desktop/party/members/{discordId}"),
        ("delete", "/desktop/party/members/{discordId}"),
        ("post", "/desktop/party/asks/{id}"),
    ] {
        d.reads::<Envelope<PartyWrite>>(m, p);
    }
    // Refusals: the app reads only the code.
    let (w, e) = d.deref("main", &d.main["components"]["schemas"]["ErrorEnvelope"]);
    for full in [false, true] {
        serde_json::from_value::<ErrorEnvelope>(d.make(w, e, full)).unwrap();
    }
}

#[test]
fn the_apps_request_bodies_fit() {
    let d = Docs::new();
    let j = |v: &dyn erased::Ser| v.json();
    d.body_fits("post", "/desktop/device/start", j(&DeviceStartBody { label: "a".into(), app_version: "1".into() }));
    d.body_fits("post", "/desktop/device/token", json!({"deviceCode": "x"}));
    d.body_fits("post", "/desktop/alerts/ack", j(&AckBody { id: "a:b:1" }));
    d.body_fits("put", "/desktop/presence", j(&PresenceBody { in_game: true, sharing: false }));
    d.body_fits("put", "/desktop/guilds/{guildId}/events/{eventId}/rsvp", j(&RsvpBody { role: None, tentative: true }));
    d.body_fits("put", "/desktop/guilds/{guildId}/events/{eventId}/waitlist", j(&WaitlistBody { role: "r".into() }));
    d.body_fits("post", "/desktop/guilds/{guildId}/loot/sessions/{sessionId}/pick", j(&PickBody { item_id: "i".into() }));
    let full = HelpBody {
        kind: Some(HelpKind::Medic),
        system: Some("Stanton".into()),
        place: Some("p".into()),
        ship: Some("s".into()),
        handle: Some("h_1".into()),
        shard: Some("pub_1".into()),
        vitals: None,
    };
    for m in ["post", "patch"] {
        d.body_fits(m, "/desktop/help", j(&full));
        d.body_fits(m, "/desktop/help", j(&HelpBody::default()));
    }
    // HelpBody's kinds are the contract's.
    let (_, op) = d.operation("post", "/desktop/help");
    let (w, hb) = d.deref("main", &op["requestBody"]["content"]["application/json"]["schema"]);
    let kinds = d.deref(w, &hb["properties"]["kind"]).1["enum"].clone();
    for k in kinds.as_array().unwrap() {
        let parsed: HelpKind = serde_json::from_value(k.clone()).unwrap();
        assert_ne!(parsed, HelpKind::Unknown);
        assert_eq!(serde_json::to_value(parsed).unwrap(), *k);
    }
    d.body_fits("post", "/desktop/party", j(&PartyPrivateBody { private: true }));
    d.body_fits("patch", "/desktop/party", j(&PartyPrivateBody { private: false }));
    d.body_fits("post", "/desktop/party/join", j(&PartyJoinBody { code: "7K2QMX".into() }));
    d.body_fits("put", "/desktop/party/beat", j(&PartyBeatBody { away: true }));
    d.body_fits("post", "/desktop/party/asks/{id}", j(&PartyAnswerBody { yes: true }));
    for b in [
        PartyMemberBody { leader: Some(true), ..Default::default() },
        PartyMemberBody { squad: Some("A".into()), ..Default::default() },
        PartyMemberBody { squad_lead: Some(false), ..Default::default() },
    ] {
        d.body_fits("patch", "/desktop/party/members/{discordId}", j(&b));
    }
    // Writes that need an Idempotency-Key still do.
    for p in [
        "/desktop/guilds/{guildId}/jobs/{jobId}/take",
        "/desktop/guilds/{guildId}/jobs/{jobId}/leave",
        "/desktop/guilds/{guildId}/loot/sessions/{sessionId}/pick",
    ] {
        let (_, op) = d.operation("post", p);
        assert!(op["parameters"].to_string().contains("IdempotencyKey"), "{p}");
    }
}

mod erased {
    pub trait Ser {
        fn json(&self) -> serde_json::Value;
    }
    impl<T: serde::Serialize> Ser for T {
        fn json(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap()
        }
    }
}

fn known<T: DeserializeOwned + PartialEq + std::fmt::Debug>(d: &Docs, which: &'static str, ptr: &str, unknown: T) {
    for v in d.enum_values(which, ptr) {
        let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{ptr}: {v}: {e}"));
        assert_ne!(t, unknown, "{ptr}: the app does not know {v}");
    }
}

#[test]
fn the_app_knows_every_enum_value() {
    let d = Docs::new();
    known(&d, "main", "/components/schemas/Scope", Scope::Unknown);
    known(&d, "main", "/components/schemas/Alert/properties/kind", AlertKind::Unknown);
    known(&d, "main", "/components/schemas/Access/properties/tier", Tier::Unknown);
    known(&d, "tabs", "/components/schemas/ErrorEnvelope/properties/code", ErrorCode::Unknown);
    known(&d, "tabs", "/components/schemas/EventRow/properties/phase", EventPhase::Unknown);
    known(&d, "tabs", "/components/schemas/EventRow/properties/mine/properties/status", RsvpStatus::Unknown);
    known(&d, "tabs", "/components/schemas/JobRow/properties/kind", JobKind::Unknown);
    known(&d, "tabs", "/components/schemas/JobRow/properties/status", JobStatus::Unknown);
    known(&d, "tabs", "/components/schemas/JobRow/properties/mine", JobMine::Unknown);
    known(&d, "tabs", "/components/schemas/LootOp/properties/status", LootOpStatus::Unknown);
    known(&d, "tabs", "/components/schemas/TradeRow/properties/status", TradeStatus::Unknown);
    known(&d, "main", "/components/schemas/HelpCall/properties/kind", HelpKind::Unknown);
    known(&d, "main", "/components/schemas/HelpCall/properties/closedWhy", HelpClosedWhy::Unknown);
    known(&d, "main", "/components/schemas/PartyMember/properties/state", MemberState::Unknown);
    known(&d, "main", "/components/schemas/PartyAsk/properties/kind", PartyAskKind::Unknown);
    known(&d, "main", "/components/schemas/PartyEvent/properties/kind", PartyEventKind::Unknown);
    known(&d, "main", "/components/schemas/PartyWrite/properties/done", PartyDone::Unknown);
    // Scope::as_str round-trips.
    for v in d.enum_values("main", "/components/schemas/Scope") {
        let s: Scope = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(s.as_str(), v.as_str().unwrap());
    }
}

#[test]
fn pinned_examples_parse() {
    let ev: Envelope<EventsTab> = serde_json::from_value(load("examples/events.json")).unwrap();
    assert!(!ev.data.events.is_empty());
    let jobs: Envelope<JobsTab> = serde_json::from_value(load("examples/jobs.json")).unwrap();
    assert!(!jobs.data.open.is_empty() || !jobs.data.posted.is_empty());
    let loot: Envelope<LootTab> = serde_json::from_value(load("examples/loot.json")).unwrap();
    let _ = loot.data.drafts;
    let trades: Envelope<TradesTab> = serde_json::from_value(load("examples/trades.json")).unwrap();
    assert!(!trades.data.incoming.is_empty() || !trades.data.outgoing.is_empty());
}

#[test]
fn drift_is_caught() {
    // Self-test of the checker: a contract that dropped a field the app
    // reads, or retyped one, must fail.
    let d = Docs::new();
    let (w, s) = d.ok_schema("get", "/desktop/me");
    let mut v = d.make(w, s, false);
    v["data"].as_object_mut().unwrap().remove("username");
    assert!(serde_json::from_value::<Envelope<Me>>(v).is_err());
    let mut v = d.make(w, s, false);
    v["data"]["serversUnavailable"] = json!("yes");
    assert!(serde_json::from_value::<Envelope<Me>>(v).is_err());
    let mut v = d.make(w, s, true);
    v["data"]["username"] = Value::Null;
    assert!(serde_json::from_value::<Envelope<Me>>(v).is_err());
}

#[test]
fn pinned_files_match_their_hashes() {
    // contract/README.md lists a SHA-256 per pinned file; editing a file
    // without updating the README (a reviewed bump) fails here.
    let readme = std::fs::read_to_string(dir().join("../README.md")).unwrap();
    let mut n = 0;
    for line in readme.lines() {
        let Some(rest) = line.trim().strip_prefix("| `") else { continue };
        let Some((file, rest)) = rest.split_once("` | `") else { continue };
        let Some((hash, _)) = rest.split_once('`') else { continue };
        let mut bytes = std::fs::read(dir().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        // Hash with LF line ends, whatever a Windows checkout made of them.
        bytes.retain(|b| *b != b'\r');
        assert_eq!(crate::contract_check::sha256_hex(&bytes), hash, "{file} differs from the pinned hash");
        n += 1;
    }
    assert_eq!(n, 6, "README should list all six pinned files");
}

/// Plain SHA-256 (FIPS 180-4), test-only, so no hashing crate is needed.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
        0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
        0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[test]
fn sha256_known_answers() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}
