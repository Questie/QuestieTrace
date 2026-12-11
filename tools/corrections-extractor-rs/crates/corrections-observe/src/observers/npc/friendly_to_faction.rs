//! npcKeys.friendlyToFaction - Questie field 13. Port of `extract/observers/npc/friendlyToFaction.ts`.
//!
//! "A" and/or "H" for the factions the NPC is friendly to; nil (Questie's default) when hostile
//! to both. Questie treats neutral NPCs (wildlife) as friendly, so a faction counts as friendly
//! when UnitReaction("player", npc) is 4 (neutral) or higher.
//!
//! Source: UnitReaction["player"][token] from Modules/Trackers/UnitState.lua, paired with the
//! NPC's GUID. A wrong pairing is possible; the strict merge guards against it.

use super::unit_state::unit_state_encounters;
use crate::observation::{Confidence, Observation};
use crate::probes::{player_faction_at, session_server_time, Faction};
use std::collections::HashSet;
use trace_data::Session;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FactionReactionValue {
    pub faction: Faction,
    pub friendly: bool,
    /// GetServerTime() at the start of the session, to order sessions; None when not recorded.
    pub session_time: Option<f64>,
}

const FRIENDLY_REACTION_MIN: f64 = 4.0;

pub fn observe(session: &Session) -> Vec<Observation<FactionReactionValue>> {
    let mut observations = Vec::new();
    // `${npcID}:${faction}:${friendly}`
    let mut seen: HashSet<(i64, Faction, bool)> = HashSet::new();
    let session_time = session_server_time(session);
    for encounter in unit_state_encounters(session, "UnitReaction", &["player"]) {
        let Some(faction) = player_faction_at(session, encounter.t) else { continue };
        let Some(reaction) = encounter.value.as_num() else { continue };
        let friendly = reaction >= FRIENDLY_REACTION_MIN;
        if !seen.insert((encounter.npc_id, faction, friendly)) {
            continue;
        }
        let value = FactionReactionValue {
            faction,
            friendly,
            session_time,
        };
        observations.push(Observation::new(encounter.npc_id, value, Confidence::High, encounter.t));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};
    use Faction::{Alliance, Horde};

    fn alliance() -> Json {
        json!({ "n": 2, "1": "Alliance", "2": "Alliance" })
    }

    fn horde() -> Json {
        json!({ "n": 2, "1": "Horde", "2": "Horde" })
    }

    fn creature_guid(id: u32) -> Json {
        json!(format!("Creature-0-5208-0-7-{id}-000032"))
    }

    /// One stream entry per (t, v); a null `v` records nil.
    fn samples(entries: &[(f64, Json)]) -> Json {
        stream(entries.iter().cloned())
    }

    fn reaction(faction: Faction, friendly: bool, session_time: Option<f64>) -> FactionReactionValue {
        FactionReactionValue {
            faction,
            friendly,
            session_time,
        }
    }

    fn observed(session: &Json) -> Vec<(i64, FactionReactionValue, Confidence, f64)> {
        with_session(session, |s| observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect())
    }

    #[test]
    fn pairs_a_reaction_recorded_at_the_same_time_as_the_target_guid() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(5.0, creature_guid(200001))]) },
                "UnitReaction": { "player": { "target": samples(&[(5.0, json!(4))]) } }}),
            vec![],
        );
        assert_eq!(observed(&session), [(200001, reaction(Alliance, true, None), Confidence::High, 5.0)]);
    }

    #[test]
    fn uses_an_unchanged_reaction_when_the_token_change_event_fired_at_the_guid_sample() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, horde())]) },
                "UnitGUID": { "mouseover": samples(&[(3.0, creature_guid(200001)), (8.0, creature_guid(200002))]) },
                "UnitReaction": { "player": { "mouseover": samples(&[(3.0, json!(2))]) } }}),
            vec![
                event(3.0, "UPDATE_MOUSEOVER_UNIT", packed(&[])),
                event(8.0, "UPDATE_MOUSEOVER_UNIT", packed(&[])),
            ],
        );
        let found: Vec<(i64, FactionReactionValue)> = observed(&session).into_iter().map(|o| (o.0, o.1)).collect();
        assert_eq!(found, [(200001, reaction(Horde, false, None)), (200002, reaction(Horde, false, None))]);
    }

    #[test]
    fn does_not_pair_a_stale_reaction_with_a_guid_sampled_at_another_event() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(3.0, creature_guid(200001)), (8.0, creature_guid(200002))]) },
                "UnitReaction": { "player": { "target": samples(&[(3.0, json!(5))]) } }}),
            vec![event(3.0, "PLAYER_TARGET_CHANGED", packed(&[])), event(8.0, "QUEST_DETAIL", packed(&[]))],
        );
        let npcs: Vec<i64> = observed(&session).into_iter().map(|o| o.0).collect();
        assert_eq!(npcs, [200001]);
    }

    #[test]
    fn treats_neutral_as_friendly_and_unfriendly_as_hostile() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(3.0, creature_guid(200001)), (5.0, creature_guid(200002))]) },
                "UnitReaction": { "player": { "target": samples(&[(3.0, json!(3)), (5.0, json!(4))]) } }}),
            vec![],
        );
        let found: Vec<(i64, bool)> = observed(&session).into_iter().map(|o| (o.0, o.1.friendly)).collect();
        assert_eq!(found, [(200001, false), (200002, true)]);
    }

    #[test]
    fn uses_either_unit_change_event_to_pair_a_reaction_for_both_tokens() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(3.0, creature_guid(200001)), (8.0, creature_guid(200002))]) },
                "UnitReaction": { "player": { "target": samples(&[(3.0, json!(5))]) } }}),
            vec![event(8.0, "UPDATE_MOUSEOVER_UNIT", packed(&[]))],
        );
        let npcs: Vec<i64> = observed(&session).into_iter().map(|o| o.0).collect();
        assert_eq!(npcs, [200001, 200002]);
    }

    // Not in friendlyToFaction.test.ts: covers the private unit-state pairing, mirroring
    // level.test.ts "should pair each guid with its own level when the target changed twice at
    // the same time".
    #[test]
    fn pairs_each_guid_with_its_own_reaction_when_the_target_changed_twice_at_the_same_time() {
        let sample = |tp: f64, v: Json| json!({ "t": 5, "tp": tp, "v": v });
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": [sample(5.1, creature_guid(200001)), sample(5.3, creature_guid(200002))] },
                "UnitReaction": { "player": { "target": [sample(5.2, json!(3)), sample(5.4, json!(5))] } }}),
            vec![],
        );
        let found: Vec<(i64, bool)> = observed(&session).into_iter().map(|o| (o.0, o.1.friendly)).collect();
        assert_eq!(found, [(200001, false), (200002, true)]);
    }

    #[test]
    fn records_one_observation_per_npc_faction_and_reaction_kind_in_a_session() {
        let session = session_json(
            json!({
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(3.0, creature_guid(200001)), (4.0, Json::Null), (5.0, creature_guid(200001))]) },
                "UnitReaction": { "player": { "target": samples(&[(3.0, json!(5)), (5.0, json!(6))]) } }}),
            vec![],
        );
        assert_eq!(observed(&session).len(), 1);
    }

    #[test]
    fn records_the_first_server_time_of_the_session() {
        let session = session_json(
            json!({
                "GetServerTime": samples(&[(0.0, json!(1790000000)), (50.0, json!(1790000050))]),
                "UnitFactionGroup": { "player": samples(&[(0.0, alliance())]) },
                "UnitGUID": { "target": samples(&[(5.0, creature_guid(200001))]) },
                "UnitReaction": { "player": { "target": samples(&[(5.0, json!(4))]) } }}),
            vec![],
        );
        let times: Vec<Option<f64>> = observed(&session).into_iter().map(|o| o.1.session_time).collect();
        assert_eq!(times, [Some(1790000000.0)]);
    }

    #[test]
    fn skips_encounters_without_a_known_player_faction() {
        let session = session_json(
            json!({
                "UnitGUID": { "target": samples(&[(5.0, creature_guid(200001))]) },
                "UnitReaction": { "player": { "target": samples(&[(5.0, json!(4))]) } }}),
            vec![],
        );
        assert_eq!(observed(&session), []);
    }

    // describe("mergeFriendlyToFaction")
}
