//! objectKeys.spawns - Questie field 4 (`{[zoneID] = {{x, y}, ...}, ...}`). Port of
//! `extract/observers/object/spawns.ts`.
//!
//! The player's zone and map position at each object encounter (mostly `target`, when the
//! player interacts with a chest or a node) and at each loot of an object (`loot`): one
//! observation per spawn point seen, tagged with the token it came from. The merge is
//! spawns_merge.rs.
//!
//! Inside a dungeon or raid the player's zone has no area, so a loot there gives no position:
//! an object looted in one is observed in that dungeon at `-1, -1` instead.

use crate::guid::GuidKind;
use crate::observation::{Confidence, Observation};
use crate::observers::object::encounters::object_encounters;
use crate::observers::object::loots::object_loots;
use crate::observers::object::soft_interact::soft_interacts;
use crate::observers::spawn::{instance_spawns, SpawnObservation, SpawnToken};
use crate::probes::{player_pos_at, player_zone_at, to_questie_map_position};
use trace_data::Session;

pub fn observe(session: &Session) -> Vec<Observation<SpawnObservation>> {
    let encounters = object_encounters(session).into_iter().map(|encounter| {
        let token = SpawnToken::from_unit_token(encounter.token).expect("every tracked unit token is a spawn token");
        (encounter.object_id, encounter.t, token)
    });
    // An object the client offered for interaction is where the player stood when it first did.
    let soft_interacts = soft_interacts(session)
        .into_iter()
        .map(|object| (object.object_id, object.t, SpawnToken::SoftInteract));
    // Looted objects (chests, crates, ...) are mostly never targeted, so their loots are a source of their own.
    let loots = object_loots(session).into_iter().map(|loot| (loot.object_id, loot.t, SpawnToken::Loot));

    let mut observations = Vec::new();
    for (object_id, t, token) in encounters.chain(soft_interacts).chain(loots) {
        let Some(zone_id) = player_zone_at(session, t) else { continue };
        let Some(pos) = player_pos_at(session, t) else { continue };
        let questie_pos = to_questie_map_position(pos);
        let value = SpawnObservation {
            zone_id,
            x: questie_pos.x,
            y: questie_pos.y,
            token,
        };
        observations.push(Observation::new(object_id, value, Confidence::High, t));
    }
    observations.extend(instance_spawns(session, GuidKind::Object));
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, session_json, stream, with_session};
    use serde_json::json;

    fn observed(functions: serde_json::Value) -> Vec<(i64, SpawnObservation, Confidence, f64)> {
        observed_with_events(functions, vec![])
    }

    fn observed_with_events(functions: serde_json::Value, events: Vec<serde_json::Value>) -> Vec<(i64, SpawnObservation, Confidence, f64)> {
        with_session(&session_json(functions, events), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect()
        })
    }

    #[test]
    fn converts_normalized_map_coordinates_to_questie_percentages() {
        let functions = json!({
            "UnitGUID": { "target": [{ "t": 10, "tp": 10, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
            // uiMapID 1436 is Westfall, area 40.
            "C_Map.GetBestMapForUnit": { "player": [{ "t": 10, "tp": 10, "v": 1436 }] },
            "C_Map.GetPlayerMapPosition": { "player": [{ "t": 10, "tp": 10, "v": { "x": 0.5611, "y": 0.6164 } }] },
        });
        let expected = SpawnObservation {
            zone_id: 40.0,
            x: 56.11,
            y: 61.64,
            token: SpawnToken::Target,
        };
        assert_eq!(observed(functions), [(2843, expected, Confidence::High, 10.0)]);
    }

    #[test]
    fn skips_encounters_where_the_player_zone_is_unknown() {
        let functions = json!({
            "UnitGUID": { "target": [{ "t": 10, "tp": 10, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
            "C_Map.GetBestMapForUnit": { "player": [] },
            "C_Map.GetPlayerMapPosition": { "player": [{ "t": 10, "tp": 10, "v": { "x": 0.3001, "y": 0.8602 } }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_encounters_where_the_player_position_is_unknown() {
        let functions = json!({
            "UnitGUID": { "target": [{ "t": 10, "tp": 10, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
            "C_Map.GetBestMapForUnit": { "player": [{ "t": 10, "tp": 10, "v": 1436 }] },
            "C_Map.GetPlayerMapPosition": { "player": [] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn returns_nothing_without_object_encounters() {
        let functions = json!({ "UnitGUID": {}, "C_Map.GetBestMapForUnit": {}, "C_Map.GetPlayerMapPosition": {} });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn observes_a_looted_objects_spawn_at_the_players_position_with_the_loot_token() {
        let functions = json!({
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } }] },
            // uiMapID 1436 is Westfall, area 40.
            "C_Map.GetBestMapForUnit": { "player": [{ "t": 0, "tp": 0, "v": 1436 }] },
            "C_Map.GetPlayerMapPosition": { "player": [{ "t": 0, "tp": 0, "v": { "x": 0.5611, "y": 0.6164 } }] },
        });
        let expected = SpawnObservation {
            zone_id: 40.0,
            x: 56.11,
            y: 61.64,
            token: SpawnToken::Loot,
        };
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(observed_with_events(functions, events), [(673206, expected, Confidence::High, 5.0)]);
    }

    #[test]
    fn should_observe_an_object_soft_interact_offered_at_the_players_position_with_the_soft_interact_token() {
        let functions = json!({
            "SoftInteractObject": stream([
                (3.0, json!({ "guid": "GameObject-0-4539-1-760891-707086-DF2E661549", "name": "" })),
                (4.0, json!({ "guid": "Creature-0-5208-0-7-823-000031", "name": "Hogger" })),
            ]),
            // uiMapID 1436 is Westfall, area 40.
            "C_Map.GetBestMapForUnit": { "player": [{ "t": 0, "tp": 0, "v": 1436 }] },
            "C_Map.GetPlayerMapPosition": { "player": [{ "t": 0, "tp": 0, "v": { "x": 0.5611, "y": 0.6164 } }] },
        });
        let expected = SpawnObservation {
            zone_id: 40.0,
            x: 56.11,
            y: 61.64,
            token: SpawnToken::SoftInteract,
        };
        assert_eq!(observed(functions), [(707086, expected, Confidence::High, 3.0)]);
    }

    #[test]
    fn places_an_object_looted_in_a_dungeon_at_minus_one_in_the_dungeon_of_its_guid() {
        // Map 3052 is The Barrow Deeps, area 16871. A dungeon map has no area of the player's own.
        let functions = json!({
            "GetLootSlotLink": { "1": [{ "t": 5, "tp": 5, "v": "|Hitem:12345::::::::1::::::::::|h[Thing]|h[|r" }] },
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "GameObject-0-3-3052-27655-566779-0000A1B2C3", "2": 1, "n": 2 } }] },
            "C_Map.GetBestMapForUnit": { "player": [{ "t": 0, "tp": 0, "v": 2900 }] },
            "C_Map.GetPlayerMapPosition": { "player": [{ "t": 0, "tp": 0, "v": { "x": 0.5, "y": 0.5 } }] },
        });
        let expected = SpawnObservation {
            zone_id: 16871.0,
            x: -1.0,
            y: -1.0,
            token: SpawnToken::Instance,
        };
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(observed_with_events(functions, events), [(566779, expected, Confidence::High, 5.0)]);
    }

    #[test]
    fn observes_an_object_looted_in_a_dungeon_once() {
        let looted = json!({ "1": "GameObject-0-3-3052-27655-566779-0000A1B2C3", "2": 1, "n": 2 });
        let item = "|Hitem:12345::::::::1::::::::::|h[Thing]|h[|r";
        let functions = json!({
            "GetLootSlotLink": { "1": [{ "t": 5, "tp": 5, "v": item }, { "t": 9, "tp": 9, "v": item }] },
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": looted }, { "t": 9, "tp": 9, "v": looted }] },
        });
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 })), event(9.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(observed_with_events(functions, events).len(), 1);
    }

    #[test]
    fn leaves_an_object_looted_in_the_open_world_without_an_instance_spawn() {
        let functions = json!({
            "GetLootSlotLink": { "1": [{ "t": 5, "tp": 5, "v": "|Hitem:12345::::::::1::::::::::|h[Thing]|h[|r" }] },
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } }] },
        });
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 }))];
        assert!(observed_with_events(functions, events)
            .iter()
            .all(|(_, spawn, _, _)| spawn.token != SpawnToken::Instance));
    }
}
