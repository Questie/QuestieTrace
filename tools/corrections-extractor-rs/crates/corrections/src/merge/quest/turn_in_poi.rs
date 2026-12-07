//! Which spawns a quest's turn-in POI joins: those of the quest's finisher. Port of
//! `extract/merge/quest/turnInPoi.ts`.

use crate::merge::quest::finished_by::FinishedByValue;
use crate::observation::Observation;
use crate::observers::quest::turn_in_poi::TurnInPoiValue;
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use indexmap::IndexMap;

/// A turn-in POI as a spawn of its quest's single finisher (TS `TurnInSpawnObservation`).
#[derive(Clone, PartialEq, Debug)]
pub enum TurnInSpawn {
    Npc(Observation<SpawnObservation>),
    Object(Observation<SpawnObservation>),
}

/// The spawn a quest turn-in POI gives its quest's single finisher. None for a quest with no or
/// several finishers: its POI cannot be attributed to one of them.
pub fn turn_in_poi_spawn(poi: &Observation<TurnInPoiValue>, finished_by: &IndexMap<i64, FinishedByValue>) -> Option<TurnInSpawn> {
    let finisher = finished_by.get(&poi.entity_id)?;
    let TurnInPoiValue { zone_id, x, y } = poi.value;
    let spawn = |entity_id| Observation {
        entity_id,
        value: SpawnObservation {
            zone_id,
            x,
            y,
            token: SpawnToken::QuestPoi,
        },
        confidence: poi.confidence,
        t: poi.t,
        session: poi.session,
    };
    match (finisher.creatures.as_slice(), finisher.objects.as_slice()) {
        (&[npc_id], []) => Some(TurnInSpawn::Npc(spawn(npc_id))),
        ([], &[object_id]) => Some(TurnInSpawn::Object(spawn(object_id))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    const BARRENS_AREA: f64 = 17.0;

    // describe("turnInPoiSpawns")

    fn poi_obs() -> Observation<TurnInPoiValue> {
        Observation::new(
            891,
            TurnInPoiValue {
                zone_id: BARRENS_AREA,
                x: 62.28,
                y: 39.03,
            },
            Confidence::High,
            5.0,
        )
    }

    fn finished_by(quest_id: i64, creatures: &[i64], objects: &[i64]) -> IndexMap<i64, FinishedByValue> {
        let value = FinishedByValue {
            creatures: creatures.to_vec(),
            objects: objects.to_vec(),
        };
        IndexMap::from([(quest_id, value)])
    }

    fn spawn_of(entity_id: i64) -> Observation<SpawnObservation> {
        let poi = poi_obs();
        Observation {
            entity_id,
            value: SpawnObservation {
                zone_id: BARRENS_AREA,
                x: 62.28,
                y: 39.03,
                token: SpawnToken::QuestPoi,
            },
            confidence: poi.confidence,
            t: poi.t,
            session: poi.session,
        }
    }

    #[test]
    fn attributes_the_poi_to_a_single_creature_finisher() {
        let spawn = turn_in_poi_spawn(&poi_obs(), &finished_by(891, &[3453], &[]));
        assert_eq!(spawn, Some(TurnInSpawn::Npc(spawn_of(3453))));
    }

    #[test]
    fn attributes_the_poi_to_a_single_object_finisher() {
        let spawn = turn_in_poi_spawn(&poi_obs(), &finished_by(891, &[], &[9000]));
        assert_eq!(spawn, Some(TurnInSpawn::Object(spawn_of(9000))));
    }

    #[test]
    fn skips_quests_with_ambiguous_or_unknown_finishers() {
        assert_eq!(turn_in_poi_spawn(&poi_obs(), &finished_by(891, &[1, 2], &[])), None);
        assert_eq!(turn_in_poi_spawn(&poi_obs(), &IndexMap::new()), None);
    }
}
