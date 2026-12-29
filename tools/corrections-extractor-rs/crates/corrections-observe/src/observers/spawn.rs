//! Spawn observations, shared by NPC and object spawns and by quest turn-in POIs (which join
//! their finisher's spawns at finalize). They are merged by `merge/spawn.rs` and the two spawn
//! merges of the `corrections` crate.

use crate::guid::GuidKind;
use crate::observation::{Confidence, Observation};
use crate::observers::item::npc_drops::loot_sources;
use crate::resources::instance_area_id;
use rustc_hash::FxHashSet;
use trace_data::Session;

/// Where a spawn position came from. Merges rank positions by it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SpawnToken {
    Target,
    Npc,
    QuestNpc,
    /// A quest turn-in POI attached to the quest's single finisher.
    QuestPoi,
    /// A loot of an object: the player stood next to it. Only objects are looted.
    Loot,
    /// An object the client offered the player to interact with, as the player came close: the
    /// player is within the soft interact range, which is no click, but closer than a target.
    SoftInteract,
    /// An npc looted inside a dungeon or raid, whose GUID and name the client hides from unit
    /// tokens there. It says the dungeon, not a position: the spawn is `-1, -1`, as Questie writes
    /// dungeon spawns.
    Instance,
}

impl SpawnToken {
    /// The unit token an encounter was seen through.
    pub fn from_unit_token(token: &str) -> Option<SpawnToken> {
        match token {
            "target" => Some(SpawnToken::Target),
            "npc" => Some(SpawnToken::Npc),
            "questnpc" => Some(SpawnToken::QuestNpc),
            "questpoi" => Some(SpawnToken::QuestPoi),
            _ => None,
        }
    }

    /// How close to the entity the player was: the merges rank positions by it. (The npc merge's
    /// table has no loot in TS; npc spawns never carry it.)
    pub fn priority(self) -> u32 {
        match self {
            SpawnToken::QuestPoi => 4,
            SpawnToken::QuestNpc | SpawnToken::Loot => 3,
            SpawnToken::Npc | SpawnToken::SoftInteract => 2,
            SpawnToken::Target | SpawnToken::Instance => 1,
        }
    }
}

/// One spawn point seen in a zone (TS `SpawnObservationValue` plus the tagged `token`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SpawnObservation {
    /// AreaTable areaID.
    pub zone_id: f64,
    /// Questie map coordinates, 0-100.
    pub x: f64,
    pub y: f64,
    pub token: SpawnToken,
}

/// One `Instance` observation per npc or object (by `kind`) looted in a dungeon or raid, once per
/// dungeon and session: the dungeon is the map of its loot source's GUID. Not limited to the
/// samples of an opening loot window, as no position is read: the GUID names the dungeon wherever
/// the player stood.
pub fn instance_spawns(session: &Session, kind: GuidKind) -> Vec<Observation<SpawnObservation>> {
    let mut looted = FxHashSet::default();
    let mut observations = Vec::new();
    for source in loot_sources(session, kind) {
        let Some(zone_id) = source.map_id.and_then(instance_area_id) else { continue };
        if looted.insert((source.source_id, zone_id.to_bits())) {
            let value = SpawnObservation {
                zone_id,
                x: -1.0,
                y: -1.0,
                token: SpawnToken::Instance,
            };
            observations.push(Observation::new(source.source_id, value, Confidence::High, source.t));
        }
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{session_json, with_session};
    use serde_json::json;

    #[test]
    fn should_observe_an_instance_spawn_for_a_looted_source_whose_item_link_is_invalid() {
        let functions = json!({
            "GetLootSlotLink": { "1": [{ "t": 5, "tp": 5, "v": "not an item link" }] },
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "Creature-0-5208-36-7-823-000031", "2": 1, "n": 2 } }] },
        });
        let spawns = with_session(&session_json(functions, vec![]), |session| {
            instance_spawns(session, GuidKind::Npc)
                .into_iter()
                .map(|obs| (obs.entity_id, obs.value.zone_id, obs.value.token))
                .collect::<Vec<_>>()
        });
        assert_eq!(spawns, [(823, 1581.0, SpawnToken::Instance)]);
    }
}
