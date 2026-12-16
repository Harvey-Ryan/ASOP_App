//! CI screenshots only (cargo feature `demo`, off in every shipped build):
//! a [`Source`] that answers from the pinned contract examples
//! (`contract/openapi/examples/`) plus made-up servers, roles and notices.
//! It opens no socket and holds no token. Writes succeed without sending.
//!
//! The Windows workflow checks the release exe does NOT contain
//! [`MARKER`], so this data can never ship.

use crate::asop::{ApiError, IdempotencyKey};
use crate::contract::*;
use crate::views::Source;
use serde::de::DeserializeOwned;

/// A string only this module contains (checked absent from the release exe).
pub const MARKER: &str = "ASOP-DEMO-DATA-NOT-FOR-RELEASE";

const EVENTS: &str = include_str!("../../../contract/openapi/examples/events.json");
const JOBS: &str = include_str!("../../../contract/openapi/examples/jobs.json");
const TRADES: &str = include_str!("../../../contract/openapi/examples/trades.json");
const LOOT: &str = include_str!("../../../contract/openapi/examples/loot.json");

const G1: &str = "1100000000000000919";
const G2: &str = "1200000000000000777";

/// The demo source.
#[derive(Debug, Default, Clone, Copy)]
pub struct Demo;

fn data<T: DeserializeOwned>(s: &str) -> Result<T, ApiError> {
    serde_json::from_str::<Envelope<T>>(s).map(|e| e.data).map_err(|_| ApiError::BadResponse)
}

fn written() -> WriteData {
    WriteData { server_now: "2026-12-03T20:15:00.000Z".into(), audit_ref: "DEMO1".into(), job: None, draft: None }
}

fn json<T: DeserializeOwned>(v: serde_json::Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|_| ApiError::BadResponse)
}

impl Demo {
    /// Display name used when signed in to the demo.
    pub fn username(&self) -> &'static str {
        std::hint::black_box(MARKER);
        "toad.pilot"
    }
}

impl Source for Demo {
    fn me(&self) -> Result<Me, ApiError> {
        let m = serde_json::json!({"discordId":"0","username":self.username(),"deviceId":"demo","scopes":[],"serversUnavailable":false,
            "access":[{"guildId":G1,"name":"Fleet 919","tag":"F919","tier":"member","modules":{"events":true,"loot":true,"jobs":true,"market":true}},
                      {"guildId":G2,"name":"Ally Corp","tag":"ALY","tier":"member","modules":{"events":true,"loot":true,"jobs":true,"market":true}}]});
        json(m)
    }
    fn guilds(&self) -> Result<Vec<Guild>, ApiError> {
        json(serde_json::json!([
            {"guildId":G1,"name":"Fleet 919","canViewBlueprints":true,"sharing":false,"nickname":"Cmdr Toad"},
            {"guildId":G2,"name":"Ally Corp","canViewBlueprints":false,"sharing":false}
        ]))
    }
    fn events(&self) -> Result<EventsTab, ApiError> {
        data(EVENTS)
    }
    fn jobs(&self) -> Result<JobsTab, ApiError> {
        data(JOBS)
    }
    fn trades(&self) -> Result<TradesTab, ApiError> {
        data(TRADES)
    }
    fn loot(&self) -> Result<LootTab, ApiError> {
        data(LOOT)
    }
    fn roles(&self) -> Result<Roles, ApiError> {
        json(serde_json::json!({"serverNow":"2026-12-03T20:15:00.000Z","serversUnavailable":false,"servers":[
            {"guildId":G1,"roles":[{"id":"1","name":"Pilot"},{"id":"2","name":"Salvage lead"},{"id":"3","name":"Member"}]},
            {"guildId":G2,"roles":[{"id":"4","name":"Ally"}]}]}))
    }
    fn org_notices(&self) -> Result<OrgNotices, ApiError> {
        json(serde_json::json!({"serverNow":"2026-12-03T20:15:00.000Z","serversUnavailable":false,"servers":[
            {"guildId":G1,"tag":"F919","name":"Fleet 919","notice":"Pyro op tonight: muster at Seraphim hangar 04 by 20:20.","noticeUntil":"2026-12-04T02:00:00.000Z","hangout":"Seraphim Station"},
            {"guildId":G2,"tag":"ALY","name":"Ally Corp","notice":null,"noticeUntil":null,"hangout":null}]}))
    }
    fn put_rsvp(&self, _: &str, _: &str, _: Option<&str>, _: bool) -> Result<(), ApiError> {
        Ok(())
    }
    fn delete_rsvp(&self, _: &str, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn put_waitlist(&self, _: &str, _: &str, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn delete_waitlist(&self, _: &str, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn take_job(&self, _: &str, _: &str, _: &IdempotencyKey) -> Result<WriteData, ApiError> {
        Ok(written())
    }
    fn leave_job(&self, _: &str, _: &str, _: &IdempotencyKey) -> Result<WriteData, ApiError> {
        Ok(written())
    }
    fn pick_loot(&self, _: &str, _: &str, _: &str, _: &IdempotencyKey) -> Result<WriteData, ApiError> {
        Ok(written())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::{self, Filter};

    #[test]
    fn demo_answers_every_view() {
        let d = Demo;
        let f = Filter::new(Some(G1), Some("F919"));
        let g = views::guild_list(&d, None).unwrap();
        assert_eq!(g.guilds[0].profile_name, "Cmdr Toad");
        assert_eq!(g.guilds[1].profile_name, "toad.pilot");
        assert!(!views::events(&d, &f).unwrap().events.is_empty());
        assert!(!views::jobs(&d, &f).unwrap().open.is_empty());
        views::trades(&d, &f).unwrap();
        assert!(!views::loot(&d, &f).unwrap().drafts.is_empty());
        assert_eq!(views::roles(&d, &f).unwrap().roles.len(), 3);
        assert_eq!(views::notices(&d, &f).unwrap().notices.len(), 1);
        assert!(views::job_take(&d, G1, "j1").unwrap().message.contains("DEMO1"));
    }
}
