//! questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7. Observed in
//! characters.rs. Port of `extract/merge/quest/characterRequirements.ts`.
//!
//! Whitelist of what was seen, without thresholds: a quest is only offered to, accepted, carried or
//! turned in by characters that may take it. Every class seen with it is allowed, 0 when every
//! class played was. Races are allowed per faction: ALL_HORDE when a Horde character was seen,
//! ALL_ALLIANCE for an Alliance one, 0 for both.

use super::characters::CharacterValue;
use crate::aggregate::Num;
use indexmap::{IndexMap, IndexSet};

/// Sightings per (raceId, classId), in first-seen order (TS keys them `"<raceId>:<classId>"`).
pub type CharacterCounts = IndexMap<CharacterValue, usize>;

/// A faction's races and QuestieDB mask (ALL_ALLIANCE / ALL_HORDE for Forever, raceMaskById in
/// src/corrections/enum/expansions.lua). Added, not OR-ed, as TS adds them (JavaScript's bitwise
/// operators truncate to 32 bits), and Skyborne uses bits 32 and 33.
pub(crate) struct FactionRaces {
    races: [f64; 5],
    pub(crate) mask: f64,
}

pub(crate) const ALLIANCE: FactionRaces = FactionRaces {
    races: [1.0, 3.0, 4.0, 7.0, 95.0],
    mask: 1.0 + 4.0 + 8.0 + 64.0 + 4294967296.0,
};
pub(crate) const HORDE: FactionRaces = FactionRaces {
    races: [2.0, 5.0, 6.0, 8.0, 96.0],
    mask: 2.0 + 16.0 + 32.0 + 128.0 + 8589934592.0,
};

/// A quest's masks: Some(0) for every race (class), Some(mask), or None to keep the base data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterRequirements {
    pub required_races: Option<f64>,
    pub required_classes: Option<f64>,
}

/// TS `mergeCharacterRequirements`: from the races and classes of the characters that saw the
/// quest (`sightings`) and every class characters play (`played_classes`), whose sighting together
/// means every class.
pub fn merge_character_requirements(sightings: &CharacterCounts, played_classes: &IndexSet<Num>) -> CharacterRequirements {
    let mut races: IndexSet<Num> = IndexSet::new();
    let mut classes: IndexSet<Num> = IndexSet::new();
    for (&(race_id, class_id), &count) in sightings {
        if count == 0 {
            continue;
        }
        races.insert(race_id);
        classes.insert(class_id);
    }
    if races.is_empty() {
        return CharacterRequirements {
            required_races: None,
            required_classes: None,
        };
    }

    let of = |faction: &FactionRaces| races.iter().any(|race| faction.races.contains(&race.0));
    let (alliance, horde) = (of(&ALLIANCE), of(&HORDE));
    // A race of neither faction cannot be named in a mask, so no race mask is decided.
    let known_races = races.iter().all(|race| ALLIANCE.races.contains(&race.0) || HORDE.races.contains(&race.0));
    let required_races = known_races.then_some(match (alliance, horde) {
        (true, true) => 0.0,
        (true, false) => ALLIANCE.mask,
        _ => HORDE.mask,
    });
    let every_class = played_classes.iter().all(|class| classes.contains(class));
    let required_classes = if every_class {
        0.0
    } else {
        classes.iter().fold(0.0, |mask, class| mask + 2f64.powf(class.0 - 1.0))
    };
    CharacterRequirements {
        required_races,
        required_classes: Some(required_classes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUMAN: f64 = 1.0;
    const ORC: f64 = 2.0;
    const UNDEAD: f64 = 5.0;
    const TAUREN: f64 = 6.0;
    const SKYBORNE_ALLIANCE: f64 = 95.0;
    const WARRIOR: f64 = 1.0;
    const PALADIN: f64 = 2.0;
    const MAGE: f64 = 8.0;
    const DRUID: f64 = 11.0;
    const ALL_ALLIANCE: f64 = 1.0 + 4.0 + 8.0 + 64.0 + 4294967296.0;
    const ALL_HORDE: f64 = 2.0 + 16.0 + 32.0 + 128.0 + 8589934592.0;

    fn classes() -> IndexSet<Num> {
        [WARRIOR, PALADIN, MAGE, DRUID].map(Num).into_iter().collect()
    }

    /// One sighting of every race and class combination given.
    fn sightings(races: &[f64], classes: &[f64]) -> CharacterCounts {
        races
            .iter()
            .flat_map(|&race_id| classes.iter().map(move |&class_id| ((Num(race_id), Num(class_id)), 1)))
            .collect()
    }

    fn merged(races: Option<f64>, classes: Option<f64>) -> CharacterRequirements {
        CharacterRequirements {
            required_races: races,
            required_classes: classes,
        }
    }

    #[test]
    fn allows_the_horde_and_the_class_of_a_single_undead_paladin() {
        assert_eq!(
            merge_character_requirements(&sightings(&[UNDEAD], &[PALADIN]), &classes()),
            merged(Some(ALL_HORDE), Some(2.0))
        );
    }

    #[test]
    fn allows_the_horde_and_druids_for_a_tauren_druid_quest() {
        assert_eq!(
            merge_character_requirements(&sightings(&[TAUREN], &[DRUID]), &classes()),
            merged(Some(ALL_HORDE), Some(1024.0))
        );
    }

    #[test]
    fn allows_the_alliance_when_only_alliance_characters_were_seen() {
        let seen = sightings(&[HUMAN, SKYBORNE_ALLIANCE], &[MAGE]);
        assert_eq!(merge_character_requirements(&seen, &classes()).required_races, Some(ALL_ALLIANCE));
    }

    #[test]
    fn allows_every_race_when_both_factions_were_seen() {
        assert_eq!(
            merge_character_requirements(&sightings(&[HUMAN, ORC], &[MAGE]), &classes()).required_races,
            Some(0.0)
        );
    }

    #[test]
    fn adds_every_class_seen() {
        assert_eq!(
            merge_character_requirements(&sightings(&[HUMAN], &[WARRIOR, MAGE]), &classes()).required_classes,
            Some(1.0 + 128.0)
        );
    }

    #[test]
    fn allows_every_class_when_all_were_seen() {
        let all = sightings(&[HUMAN], &[WARRIOR, PALADIN, MAGE, DRUID]);
        assert_eq!(merge_character_requirements(&all, &classes()).required_classes, Some(0.0));
    }

    #[test]
    fn decides_no_race_mask_when_a_race_seen_with_the_quest_has_no_questiedb_race_bit() {
        assert_eq!(
            merge_character_requirements(&sightings(&[HUMAN, 70.0], &[MAGE]), &classes()).required_races,
            None
        );
    }

    #[test]
    fn decides_nothing_without_sightings() {
        assert_eq!(merge_character_requirements(&CharacterCounts::new(), &classes()), merged(None, None));
    }
}
