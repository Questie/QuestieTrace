//! The player's faction for every quest a session saw. Tells starters, finishers and rewards of
//! Alliance and Horde apart (the faction split, a merge). requiredRaces and requiredClasses come from the
//! race and class of the same sightings (characters.rs). Port of
//! `extract/observers/quest/requiredRaces.ts`.

use super::encounters::quest_encounters;
use crate::aggregate::Num;
use crate::observation::{Confidence, Observation};
use crate::probes::{player_faction_at, Faction};
use rustc_hash::FxHashSet;
use trace_data::stream::{entry_t, entry_v, get_stream};
use trace_data::{KeyRef, Session, Value};

/// QUEST_ACCEPTED's quest id: Era, TBC, Wrath and Mists send (questLogIndex, questID), Forever
/// sends (questID) alone.
pub(crate) fn accepted_quest_id(args: Option<&Value>) -> Option<f64> {
    let args = args.filter(|args| args.is_table())?;
    let value = if args.get("n").and_then(Value::as_num) == Some(1.0) {
        args.get(1)
    } else {
        args.get(2)
    };
    value?.as_num().filter(|&id| id > 0.0)
}

/// TS `questSightings`: every time the session saw a quest, as (questID, t): accepted, in the
/// quest log, in a quest frame or in a gossip list.
pub fn quest_sightings(session: &Session) -> Vec<(f64, f64)> {
    let mut sightings: Vec<(f64, f64)> = quest_encounters(session).into_iter().map(|e| (e.quest_id, e.t)).collect();
    for event in session.events() {
        if !event.is("QUEST_ACCEPTED") {
            continue;
        }
        if let Some(quest_id) = accepted_quest_id(event.args()) {
            sightings.push((quest_id, event.t()));
        }
    }
    for entry in get_stream(session, "QuestLog", &[]).unwrap_or(&[]) {
        let Some(quest_ids) = entry_v(entry).and_then(Value::as_array) else {
            continue;
        };
        for quest_id in quest_ids.iter().filter_map(Value::as_num).filter(|&id| id > 0.0) {
            sightings.push((quest_id, entry_t(entry)));
        }
    }
    for name in ["C_GossipInfo.GetAvailableQuests", "C_GossipInfo.GetActiveQuests"] {
        for entry in get_stream(session, name, &[]).unwrap_or(&[]) {
            let Some(quests) = entry_v(entry).and_then(Value::as_array) else { continue };
            for quest_id in quests.iter().filter_map(|quest| quest.get("questID")?.as_num()).filter(|&id| id > 0.0) {
                sightings.push((quest_id, entry_t(entry)));
            }
        }
    }
    sightings
}

/// TS `observeQuestFactions`: the player's faction for every quest the session saw, accepted,
/// in the quest log, in a quest frame or in a gossip list. Once per quest and faction.
pub fn observe_quest_factions(session: &Session) -> Vec<Observation<Faction>> {
    let sightings = quest_sightings(session);
    // A sighting before the first faction sample still belongs to the character's faction.
    // Counting it can only cancel a restriction, never cause one.
    let first_faction = get_stream(session, "UnitFactionGroup", &[KeyRef::Str("player")])
        .unwrap_or(&[])
        .iter()
        .find_map(|entry| player_faction_at(session, entry_t(entry)));
    let mut observations = Vec::new();
    // `${questID}:${faction}`
    let mut seen: FxHashSet<(Num, Faction)> = FxHashSet::default();
    for (quest_id, t) in sightings {
        let Some(faction) = player_faction_at(session, t).or(first_faction) else {
            continue;
        };
        if !seen.insert((Num(quest_id), faction)) {
            continue;
        }
        observations.push(Observation::new(quest_id as i64, faction, Confidence::High, t));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};
    use Faction::{Alliance, Horde};

    fn faction_group(name: &str) -> Json {
        json!({ "n": 2, "1": name, "2": name })
    }

    fn player_faction(name: &str, t: f64) -> Json {
        json!({ "player": stream([(t, faction_group(name))]) })
    }

    fn observed(session: &Json) -> Vec<(i64, Faction)> {
        with_session(session, |s| observe_quest_factions(s).into_iter().map(|o| (o.entity_id, o.value)).collect())
    }

    // describe("observeQuestFactions")

    #[test]
    fn records_the_players_faction_for_an_accepted_quest() {
        let session = session_json(
            json!({ "UnitFactionGroup": player_faction("Alliance", 0.0) }),
            vec![event(5.0, "QUEST_ACCEPTED", packed(&[json!(99001)]))],
        );
        assert_eq!(observed(&session), [(99001, Alliance)]);
    }

    #[test]
    fn records_quests_shown_in_a_quest_frame_and_in_gossip_lists() {
        let session = session_json(
            json!({
                "UnitFactionGroup": player_faction("Horde", 0.0),
                "GetQuestID": stream([(2.0, json!(99001))]),
                "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 99002 }]))]),
                "C_GossipInfo.GetActiveQuests": stream([(4.0, json!([{ "questID": 99003 }]))]),
            }),
            vec![],
        );
        assert_eq!(observed(&session), [(99001, Horde), (99002, Horde), (99003, Horde)]);
    }

    #[test]
    fn records_quests_that_are_in_the_quest_log() {
        let session = session_json(
            json!({ "UnitFactionGroup": player_faction("Horde", 0.0), "QuestLog": stream([(0.0, json!([99001, 99002])), (5.0, json!([99002]))]) }),
            vec![],
        );
        assert_eq!(observed(&session), [(99001, Horde), (99002, Horde)]);
    }

    #[test]
    fn uses_the_first_known_faction_for_sightings_before_the_first_faction_sample() {
        let session = session_json(
            json!({ "UnitFactionGroup": player_faction("Horde", 5.0), "QuestLog": stream([(0.0, json!([99001]))]) }),
            vec![],
        );
        assert_eq!(observed(&session), [(99001, Horde)]);
    }

    #[test]
    fn records_each_quest_only_once_per_session() {
        let session = session_json(
            json!({ "UnitFactionGroup": player_faction("Alliance", 0.0), "GetQuestID": stream([(2.0, json!(99001))]) }),
            vec![event(5.0, "QUEST_ACCEPTED", packed(&[json!(99001)]))],
        );
        assert_eq!(observed(&session).len(), 1);
    }

    #[test]
    fn ignores_unfactioned_players() {
        let session = session_json(
            json!({ "UnitFactionGroup": player_faction("Neutral", 0.0) }),
            vec![event(5.0, "QUEST_ACCEPTED", packed(&[json!(99001)]))],
        );
        assert_eq!(observed(&session), []);
    }
}
