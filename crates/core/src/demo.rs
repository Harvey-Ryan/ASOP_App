//! CI screenshots only (cargo feature `demo`, off in every shipped build):
//! a [`Source`] that answers from the pinned contract examples
//! (`contract/openapi/examples/`) plus made-up servers, roles and notices.
//! It opens no socket and holds no token. Writes succeed without sending.
//!
//! The Windows workflow checks the release exe does NOT contain
//! [`MARKER`], so this data can never ship.

use crate::asop::{ApiError, IdempotencyKey};
use crate::contract::*;
use crate::sos::LiveSource;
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
    fn presence(&self) -> Result<Presence, ApiError> {
        json(serde_json::json!({"serverNow":"2026-12-03T20:15:00.000Z","hiddenGuilds":0,"serversUnavailable":false,
            "me":{"sharing":true,"inGame":true},"players":[
            {"discordId":"0","username":"Cmdr Toad","rsiHandle":"ToadPilot","guildTags":["F919"],"since":"2026-12-03T19:40:00.000Z","lastSeen":"2026-12-03T20:14:30.000Z"},
            {"discordId":"0","username":"Vexa","rsiHandle":null,"guildTags":["F919","ALY"],"since":"2026-12-03T18:05:00.000Z","lastSeen":"2026-12-03T20:14:50.000Z"},
            {"discordId":"0","username":"Quill","rsiHandle":"Quill_SC","guildTags":["F919"],"since":"2026-12-03T20:02:00.000Z","lastSeen":"2026-12-03T20:15:00.000Z"},
            {"discordId":"0","username":"Ally Scout","rsiHandle":null,"guildTags":["ALY"],"since":"2026-12-03T19:00:00.000Z","lastSeen":"2026-12-03T20:14:00.000Z"}]}))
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

const NOW: &str = "2026-12-03T20:15:00.000Z";

fn help_call(id: &str, name: &str, kind: &str, place: &str, ship: &str, mine: bool, on_it: &[&str]) -> serde_json::Value {
    let on: Vec<serde_json::Value> = on_it.iter().map(|n| serde_json::json!({"discordId":"0","username":n,"at":NOW})).collect();
    serde_json::json!({"id":id,"discordId":"0","username":name,"kind":kind,"system":"Stanton","place":place,"ship":ship,"seenAt":null,
        "handle":null,"shard":"pub_euw1b_0000_100","vitals":null,"vitalsAt":null,"openedAt":"2026-12-03T20:08:00.000Z",
        "expiresAt":"2026-12-03T20:38:00.000Z","closedAt":null,"closedWhy":null,"onIt":on,"mine":mine,"imOnIt":false,"guildTags":["F919"]})
}

fn party_state() -> serde_json::Value {
    let m = |name: &str, squad: &str, lead: bool, leader: bool, you: bool, state: &str, help: bool| {
        serde_json::json!({"discordId":format!("1{}", name.len()),"username":name,"squad":squad,"squadLead":lead,"leader":leader,"you":you,
            "state":state,"goneMinutes":null,"vitals":null,"vitalsAt":null,"help":help})
    };
    serde_json::json!({"serverNow":NOW,"party":{"code":"7K2QMX","private":false,"youLead":true,"leaderId":"0","leadSquad":"A","max":12,"squads":["A","B"],
        "members":[m("toad.pilot","A",true,true,true,"online",false),m("Wing","A",false,false,false,"online",true),m("Rook","B",true,false,false,"away",false),m("Mags","",false,false,false,"gone",false)]},
        "asks":[{"id":"ask1","kind":"request","fromId":"0","fromName":"Vex","at":NOW,"expiresAt":"2026-12-03T20:17:00.000Z"}],
        "beatMs":5000,"events":[],"eventsTop":0})
}

fn party_written() -> Result<PartyWrite, ApiError> {
    json(serde_json::json!({"done":"changed","state":party_state()}))
}

impl LiveSource for Demo {
    fn alerts(&self) -> Result<AlertsAnswer, ApiError> {
        Ok(AlertsAnswer { success: true, data: Vec::new(), server_now: NOW.into() })
    }
    fn help(&self) -> Result<Help, ApiError> {
        json(serde_json::json!({"serverNow":NOW,"mine":null,"hiddenGuilds":0,"serversUnavailable":false,"calls":[
            help_call("demo1","Wing","medic","Daymar, near Shubin SAL-2","Cutlass Red",false,&["Rook"]),
            help_call("demo2","Mags","fuel","ARC-L1","Prospector",false,&[])]}))
    }
    fn open_help(&self, _: &HelpBody) -> Result<HelpOpened, ApiError> {
        json(serde_json::json!({"serverNow":NOW,"again":false,"call":help_call("demo0",self.username(),"","Daymar","",true,&[])}))
    }
    fn update_help(&self, _: &HelpBody) -> Result<HelpUpdated, ApiError> {
        json(serde_json::json!({"serverNow":NOW,"call":null}))
    }
    fn cancel_help(&self) -> Result<HelpCancelled, ApiError> {
        Ok(HelpCancelled { cancelled: false })
    }
    fn help_on_it(&self, id: &str) -> Result<HelpCall, ApiError> {
        json(help_call(id, "Wing", "medic", "Daymar", "", false, &[]))
    }
    fn party(&self) -> Result<PartyState, ApiError> {
        json(party_state())
    }
    fn party_create(&self, _: bool) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_set_private(&self, _: bool) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_join(&self, _: &str) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_leave(&self) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_end(&self) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_member(&self, _: &str, _: &PartyMemberBody) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_take_out(&self, _: &str) -> Result<PartyWrite, ApiError> {
        party_written()
    }
    fn party_answer(&self, _: &str, _: bool) -> Result<PartyWrite, ApiError> {
        party_written()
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
        assert_eq!(views::players(&d, &f).unwrap().players.len(), 3);
        assert_eq!(views::notices(&d, &f).unwrap().notices.len(), 1);
        assert!(views::job_take(&d, G1, "j1").unwrap().message.contains("DEMO1"));
    }

    #[test]
    fn demo_answers_sos_and_party_without_beating() {
        use crate::party::{Party, PartyConfig};
        use crate::sos::{Sos, SosConfig};
        let party = Party::new(None, || false, |_| {}, PartyConfig::default());
        let sos = Sos::new(std::sync::Arc::new(Demo), crate::presence::GameInfo::default, party, None, SosConfig::default());
        assert_eq!(sos.help_view(false).unwrap().calls.len(), 2);
        let p = sos.party_view(false).unwrap();
        assert_eq!(p.party.unwrap().members.len(), 4);
        assert_eq!(sos.party().live_threads(), 0, "the demo never beats");
        let d = sos.prepare(false).unwrap();
        assert!(sos.send(&d.token, "medic", "Daymar", "", false).is_ok());
    }
}
