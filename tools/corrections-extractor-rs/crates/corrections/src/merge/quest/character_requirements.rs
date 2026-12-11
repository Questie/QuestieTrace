//! questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7. Observed in
//! characters.rs. Port of `extract/merge/quest/characterRequirements.ts`.
//!
//! Whitelist of what was seen: a quest is only offered to, accepted, carried or turned in by
//! characters that may take it. Every class seen with it is allowed, 0 when every class played
//! was.
//!
//! Every race seen is allowed, however rarely. Of the races not seen, those of the faction seen
//! are left out when no character of them played an allowed class (the class mask hides it from
//! them anyway) or when [`MIN_EXPECTED_SIGHTINGS`] of them were expected: the characters that saw
//! the quest, times the race's share of the faction's characters of an allowed class. When races
//! were only left out for their classes, the faction's mask is written instead, as it hides the
//! quest from the same characters. Races come after classes, as the classes seen decide who could
//! have seen the quest.
//!
//! Both factions seen means 0 (every race), unless only Skyborne races were seen: the same test
//! runs over the races of both factions then, and 0 stays when a race of neither Skyborne kind is
//! left.

use crate::aggregate::Num;
use crate::observers::quest::characters::CharacterValue;
use indexmap::{IndexMap, IndexSet};

/// Sightings per (raceId, classId), in first-seen order (TS keys them `"<raceId>:<classId>"`).
pub type CharacterCounts = IndexMap<CharacterValue, usize>;

/// A faction's races and QuestieDB mask (ALL_ALLIANCE / ALL_HORDE for Forever, raceMaskById in
/// src/corrections/enum/expansions.lua). Added, not OR-ed, as TS adds them (JavaScript's bitwise
/// operators truncate to 32 bits), and Skyborne uses bits 32 and 33.
pub struct FactionRaces {
    races: [f64; 5],
    pub mask: f64,
}

pub const ALLIANCE: FactionRaces = FactionRaces {
    races: [1.0, 3.0, 4.0, 7.0, 95.0],
    mask: 1.0 + 4.0 + 8.0 + 64.0 + 4294967296.0,
};
pub const HORDE: FactionRaces = FactionRaces {
    races: [2.0, 5.0, 6.0, 8.0, 96.0],
    mask: 2.0 + 16.0 + 32.0 + 128.0 + 8589934592.0,
};

/// raceMaskById of QuestieDB: every race id with its mask bit, in the order a mask adds them.
const RACE_BITS: [(f64, f64); 10] = [
    (1.0, 1.0),
    (2.0, 2.0),
    (3.0, 4.0),
    (4.0, 8.0),
    (5.0, 16.0),
    (6.0, 32.0),
    (7.0, 64.0),
    (8.0, 128.0),
    (95.0, 4294967296.0),
    (96.0, 8589934592.0),
];
const SKYBORNE: [f64; 2] = [95.0, 96.0];

/// Sightings of a race expected, and not seen, before the quest is taken to be closed to it.
pub const MIN_EXPECTED_SIGHTINGS: f64 = 10.0;

/// A quest's masks: Some(0) for every race (class), Some(mask), or None to keep the base data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterRequirements {
    pub required_races: Option<f64>,
    pub required_classes: Option<f64>,
}

/// TS `mergeCharacterRequirements`: from the races and classes of the characters that saw the
/// quest (`sightings`) and the characters played of every race and class (`played`), whose
/// classes together mean every class. A quest that needs a profession (`profession`) is open to
/// every class and to every race of the factions seen: the characters that took it are only those
/// that took up the profession.
pub fn merge_character_requirements(sightings: &CharacterCounts, played: &CharacterCounts, profession: bool) -> CharacterRequirements {
    let mut races: IndexSet<Num> = IndexSet::new();
    let mut classes: IndexSet<Num> = IndexSet::new();
    let mut characters = 0;
    for (&(race_id, class_id), &count) in sightings {
        if count == 0 {
            continue;
        }
        races.insert(race_id);
        classes.insert(class_id);
        characters += count;
    }
    if races.is_empty() {
        return CharacterRequirements {
            required_races: None,
            required_classes: None,
        };
    }

    let every_class = profession || played.keys().all(|(_, class_id)| classes.contains(class_id));
    let required_classes = Some(if every_class {
        0.0
    } else {
        classes.iter().fold(0.0, |mask, class| mask + 2f64.powf(class.0 - 1.0))
    });
    let decided = |required_races| CharacterRequirements {
        required_races,
        required_classes,
    };

    // A race of neither faction cannot be named in a mask, so no race mask is decided.
    if !races.iter().all(|race| RACE_BITS.iter().any(|(id, _)| *id == race.0)) {
        return decided(None);
    }

    let of = |faction: &FactionRaces| races.iter().any(|race| faction.races.contains(&race.0));
    let (alliance, horde) = (of(&ALLIANCE), of(&HORDE));
    let faction = if alliance { &ALLIANCE } else { &HORDE };
    // The races the quest may be open to: those of the faction seen, or of both.
    let pool: Vec<(f64, f64)> = RACE_BITS
        .into_iter()
        .filter(|(race, _)| (alliance && horde) || faction.races.contains(race))
        .collect();

    // The characters played of each of them, of the classes the quest allows.
    let played_of = |race: f64| -> usize {
        let of_the_race = played
            .iter()
            .filter(|((race_id, class_id), _)| race_id.0 == race && (every_class || classes.contains(class_id)));
        of_the_race.map(|(_, &count)| count).sum()
    };
    let pool_total: usize = pool.iter().map(|&(race, _)| played_of(race)).sum();
    let kept: Vec<(f64, f64)> = pool
        .iter()
        .copied()
        .filter(|&(race, _)| {
            let share = if pool_total > 0 { played_of(race) as f64 / pool_total as f64 } else { 0.0 };
            profession || races.contains(&Num(race)) || pool_total == 0 || (share > 0.0 && characters as f64 * share < MIN_EXPECTED_SIGHTINGS)
        })
        .collect();

    if alliance && horde && !kept.iter().all(|(race, _)| SKYBORNE.contains(race)) {
        return decided(Some(0.0));
    }
    // Races left out only for playing no allowed class are hidden by the class mask already: the
    // faction reads easier.
    let expected_but_unseen = pool.iter().any(|entry| !kept.contains(entry) && played_of(entry.0) > 0);
    let one_faction = !(alliance && horde);
    if one_faction && !expected_but_unseen {
        return decided(Some(faction.mask));
    }
    decided(Some(kept.iter().fold(0.0, |mask, (_, bit)| mask + bit)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUMAN: f64 = 1.0;
    const ORC: f64 = 2.0;
    const DWARF: f64 = 3.0;
    const NIGHT_ELF: f64 = 4.0;
    const UNDEAD: f64 = 5.0;
    const TAUREN: f64 = 6.0;
    const GNOME: f64 = 7.0;
    const TROLL: f64 = 8.0;
    const SKYBORNE_ALLIANCE: f64 = 95.0;
    const SKYBORNE_HORDE: f64 = 96.0;
    const WARRIOR: f64 = 1.0;
    const PALADIN: f64 = 2.0;
    const HUNTER: f64 = 3.0;
    const ROGUE: f64 = 4.0;
    const PRIEST: f64 = 5.0;
    const SHAMAN: f64 = 7.0;
    const MAGE: f64 = 8.0;
    const WARLOCK: f64 = 9.0;
    const DRUID: f64 = 11.0;
    const ALL_ALLIANCE: f64 = 1.0 + 4.0 + 8.0 + 64.0 + 4294967296.0;
    const ALL_HORDE: f64 = 2.0 + 16.0 + 32.0 + 128.0 + 8589934592.0;
    const BIT_HUMAN: f64 = 1.0;
    const BIT_DWARF: f64 = 4.0;
    const BIT_TAUREN: f64 = 32.0;
    const BIT_SKYBORNE_ALLIANCE: f64 = 4294967296.0;
    const BIT_SKYBORNE_HORDE: f64 = 8589934592.0;

    /// The race and class combinations of WoW Forever.
    const COMBINATIONS: [(f64, &[f64]); 10] = [
        (HUMAN, &[HUNTER, MAGE, PALADIN, PRIEST, ROGUE, WARLOCK, WARRIOR]),
        (DWARF, &[HUNTER, PALADIN, PRIEST, ROGUE, SHAMAN, WARRIOR]),
        (NIGHT_ELF, &[DRUID, HUNTER, PRIEST, ROGUE, WARRIOR]),
        (GNOME, &[MAGE, PRIEST, ROGUE, WARLOCK, WARRIOR]),
        (ORC, &[HUNTER, MAGE, ROGUE, SHAMAN, WARLOCK, WARRIOR]),
        (UNDEAD, &[MAGE, PALADIN, PRIEST, ROGUE, WARLOCK, WARRIOR]),
        (TAUREN, &[DRUID, HUNTER, SHAMAN, WARRIOR]),
        (TROLL, &[HUNTER, MAGE, PRIEST, ROGUE, SHAMAN, WARLOCK, WARRIOR]),
        (SKYBORNE_ALLIANCE, &[DRUID, HUNTER, MAGE, ROGUE, WARRIOR]),
        (SKYBORNE_HORDE, &[DRUID, HUNTER, ROGUE, SHAMAN, WARRIOR]),
    ];

    /// A hundred characters played of every combination.
    fn played() -> CharacterCounts {
        let combinations = COMBINATIONS.iter();
        combinations
            .flat_map(|&(race_id, classes)| classes.iter().map(move |&class_id| ((Num(race_id), Num(class_id)), 100)))
            .collect()
    }

    /// `count` sightings of every race and class combination given.
    fn sightings(races: &[f64], classes: &[f64], count: usize) -> CharacterCounts {
        races
            .iter()
            .flat_map(|&race_id| classes.iter().map(move |&class_id| ((Num(race_id), Num(class_id)), count)))
            .collect()
    }

    fn seen(characters: &[(f64, f64, usize)]) -> CharacterCounts {
        characters
            .iter()
            .map(|&(race_id, class_id, count)| ((Num(race_id), Num(class_id)), count))
            .collect()
    }

    fn merge(seen: &CharacterCounts) -> CharacterRequirements {
        merge_character_requirements(seen, &played(), false)
    }

    #[test]
    fn allows_only_tauren_when_many_tauren_and_no_other_race_saw_the_quest() {
        assert_eq!(merge(&sightings(&[TAUREN], &[WARRIOR, DRUID], 100)).required_races, Some(BIT_TAUREN));
    }

    #[test]
    fn allows_the_faction_when_too_few_characters_saw_the_quest_to_tell() {
        assert_eq!(merge(&sightings(&[HUMAN], &[WARRIOR], 1)).required_races, Some(ALL_ALLIANCE));
        assert_eq!(merge(&sightings(&[TAUREN], &[WARRIOR], 1)).required_races, Some(ALL_HORDE));
    }

    #[test]
    fn allows_the_faction_when_only_races_with_no_character_of_an_allowed_class_are_left_out() {
        assert_eq!(merge(&sightings(&[DWARF], &[PALADIN], 1)).required_races, Some(ALL_ALLIANCE));
        assert_eq!(merge(&sightings(&[TAUREN], &[DRUID], 1)).required_races, Some(ALL_HORDE));
    }

    #[test]
    fn leaves_out_a_race_with_no_character_of_an_allowed_class_along_with_one_expected_but_not_seen() {
        assert_eq!(merge(&sightings(&[TAUREN], &[DRUID], 100)).required_races, Some(BIT_TAUREN));
    }

    #[test]
    fn keeps_a_race_seen_once_among_many_of_another() {
        let seen = seen(&[(DWARF, PRIEST, 39), (HUMAN, PRIEST, 1)]);
        assert_eq!(merge(&seen).required_races, Some(BIT_HUMAN + BIT_DWARF));
    }

    #[test]
    fn keeps_a_skyborne_race_seen_with_a_race_quest() {
        let seen = seen(&[(TAUREN, WARRIOR, 100), (SKYBORNE_HORDE, WARRIOR, 1)]);
        assert_eq!(merge(&seen).required_races, Some(BIT_TAUREN + BIT_SKYBORNE_HORDE));
    }

    #[test]
    fn allows_only_skyborne_when_many_skyborne_characters_of_both_factions_saw_the_quest() {
        let seen = sightings(&[SKYBORNE_ALLIANCE, SKYBORNE_HORDE], &[DRUID], 100);
        assert_eq!(merge(&seen).required_races, Some(BIT_SKYBORNE_ALLIANCE + BIT_SKYBORNE_HORDE));
    }

    #[test]
    fn allows_every_race_when_few_skyborne_characters_of_both_factions_saw_the_quest() {
        let seen = sightings(&[SKYBORNE_ALLIANCE, SKYBORNE_HORDE], &[WARRIOR], 1);
        assert_eq!(merge(&seen).required_races, Some(0.0));
    }

    #[test]
    fn allows_every_race_when_both_factions_saw_the_quest() {
        assert_eq!(merge(&sightings(&[HUMAN, ORC], &[MAGE], 100)).required_races, Some(0.0));
    }

    #[test]
    fn allows_every_race_when_characters_of_every_race_saw_the_quest() {
        let races: Vec<f64> = COMBINATIONS.iter().map(|&(race_id, _)| race_id).collect();
        assert_eq!(merge(&sightings(&races, &[WARRIOR], 1)).required_races, Some(0.0));
    }

    #[test]
    fn allows_the_classes_seen() {
        assert_eq!(merge(&sightings(&[UNDEAD], &[PALADIN], 1)).required_classes, Some(2.0));
        assert_eq!(merge(&sightings(&[HUMAN], &[WARRIOR, MAGE], 1)).required_classes, Some(1.0 + 128.0));
    }

    #[test]
    fn allows_every_class_when_all_were_seen() {
        let classes: IndexSet<Num> = played().keys().map(|&(_, class_id)| class_id).collect();
        let classes: Vec<f64> = classes.iter().map(|class_id| class_id.0).collect();
        assert_eq!(merge(&sightings(&[HUMAN], &classes, 1)).required_classes, Some(0.0));
    }

    #[test]
    fn allows_every_class_and_the_faction_of_a_quest_that_needs_a_profession() {
        let seen = sightings(&[HUMAN], &[WARRIOR, HUNTER], 100);
        let merged = merge_character_requirements(&seen, &played(), true);
        assert_eq!((merged.required_classes, merged.required_races), (Some(0.0), Some(ALL_ALLIANCE)));
    }

    #[test]
    fn decides_no_race_mask_when_a_race_seen_with_the_quest_has_no_questiedb_race_bit() {
        assert_eq!(merge(&sightings(&[HUMAN, 70.0], &[MAGE], 1)).required_races, None);
    }

    #[test]
    fn decides_nothing_without_sightings() {
        let nothing = CharacterRequirements {
            required_races: None,
            required_classes: None,
        };
        assert_eq!(merge(&CharacterCounts::new()), nothing);
    }

    #[test]
    fn allows_the_faction_when_no_character_was_played() {
        let seen = sightings(&[TAUREN], &[WARRIOR], 100);
        assert_eq!(
            merge_character_requirements(&seen, &CharacterCounts::new(), false).required_races,
            Some(ALL_HORDE)
        );
    }
}
