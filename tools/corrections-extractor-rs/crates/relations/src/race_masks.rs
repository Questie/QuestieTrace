//! Questie's requiredRaces / requiredClasses bitmasks. Race masks use bits above 32 (Forever's
//! Skyborne races), so masks are `u64`.

use crate::model::{QuestCatalog, QuestId};

/// Questie race mask bit per Blizzard race id. Not simply 2^(id - 1): Skyborne (95, 96) use bits
/// 32 and 33. Mirrors QuestieDB `src/corrections/enum/expansions.lua` raceMaskById.
pub fn race_bit(race_id: i64) -> Option<u64> {
    Some(match race_id {
        1 => 1,        // Human
        2 => 2,        // Orc
        3 => 4,        // Dwarf
        4 => 8,        // Night Elf
        5 => 16,       // Undead
        6 => 32,       // Tauren
        7 => 64,       // Gnome
        8 => 128,      // Troll
        9 => 256,      // Goblin
        10 => 512,     // Blood Elf
        11 => 1024,    // Draenei
        22 => 1 << 21, // Worgen
        24 => 1 << 23, // Pandaren
        25 => 1 << 24, // Pandaren (Alliance)
        26 => 1 << 25, // Pandaren (Horde)
        95 => 1 << 32, // Skyborne (Alliance)
        96 => 1 << 33, // Skyborne (Horde)
        _ => return None,
    })
}

/// Class bits are 2^(classId - 1); None for ids that have no bit.
pub fn class_bit(class_id: i64) -> Option<u64> {
    (1..=64).contains(&class_id).then(|| 1u64 << (class_id - 1))
}

const MAX_CLASS_ID: i64 = 16;

/// Every race bit Questie masks know: [`race_bit`] over all race ids (Blizzard race ids fit in
/// a byte).
fn known_race_bits() -> u64 {
    (0..=255).filter_map(race_bit).fold(0, |bits, bit| bits | bit)
}

fn known_class_bits() -> u64 {
    (1..=MAX_CLASS_ID).filter_map(class_bit).fold(0, |bits, bit| bits | bit)
}

/// The bits of `known` some quest's mask explicitly allows: the playable races/classes, not every
/// known id. Every known bit when no quest restricts at all (otherwise every audience would be
/// empty).
fn bits_in_use(masks: impl Iterator<Item = Option<u64>>, known: u64) -> u64 {
    let used = masks.flatten().fold(0, |bits, mask| bits | (mask & known));
    if used == 0 {
        known
    } else {
        used
    }
}

/// The part of `universe` a quest's mask allows; an absent or 0 mask allows all of it.
fn audience(mask: Option<u64>, universe: u64) -> u64 {
    match mask {
        Some(mask) if mask != 0 => mask & universe,
        _ => universe,
    }
}

/// Who can take a quest, as the catalog's masks say. An audience is a bitmask in Questie's
/// requiredRaces / requiredClasses bit space, limited to the races and classes some catalog quest
/// explicitly allows (the playable ones), so two audiences overlap exactly when their masks share a
/// bit.
pub struct Audiences<'a> {
    catalog: &'a QuestCatalog,
    race_universe: u64,
    class_universe: u64,
}

impl<'a> Audiences<'a> {
    pub fn new(catalog: &'a QuestCatalog) -> Self {
        let quests = || catalog.quests.values();
        Audiences {
            catalog,
            race_universe: bits_in_use(quests().map(|quest| quest.required_races), known_race_bits()),
            class_universe: bits_in_use(quests().map(|quest| quest.required_classes), known_class_bits()),
        }
    }

    pub fn races_of(&self, quest_id: QuestId) -> u64 {
        audience(self.catalog.quest(quest_id).and_then(|quest| quest.required_races), self.race_universe)
    }

    pub fn classes_of(&self, quest_id: QuestId) -> u64 {
        audience(self.catalog.quest(quest_id).and_then(|quest| quest.required_classes), self.class_universe)
    }

    /// True when no character can take both quests (disjoint races or disjoint classes).
    pub fn are_disjoint(&self, a: QuestId, b: QuestId) -> bool {
        self.races_of(a) & self.races_of(b) == 0 || self.classes_of(a) & self.classes_of(b) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skyborne_races_use_bits_above_32() {
        assert_eq!(race_bit(95), Some(4_294_967_296));
        assert_eq!(race_bit(96), Some(8_589_934_592));
        assert_eq!(race_bit(12), None);
    }

    #[test]
    fn class_bits_start_at_one_for_warriors() {
        assert_eq!(class_bit(1), Some(1));
        assert_eq!(class_bit(11), Some(1024));
        assert_eq!(class_bit(0), None);
    }
}
