//! Spawn observations, shared by NPC and object spawns and by quest turn-in POIs (which join
//! their finisher's spawns at finalize). They are merged by `merge/spawn.rs` and the two spawn
//! merges of the `corrections` crate.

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
            SpawnToken::Npc => 2,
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
