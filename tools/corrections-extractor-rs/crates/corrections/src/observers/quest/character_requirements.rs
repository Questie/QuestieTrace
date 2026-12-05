//! questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7. Observed in
//! characters.rs. Port of `extract/merge/quest/characterRequirements.ts`.
//!
//! Whitelist: a quest is only offered to, accepted, carried or turned in by characters that may
//! take it, so every race and class seen with it is allowed. A race or class never seen with it is
//! not proof that it may not: few such characters may have come by, e.g. Horde in an Alliance
//! starting area. So it stays allowed unless at least EXPECTED_MIN sightings of it were expected
//! from the characters within LEVEL_BAND levels of the quest: classes in the shares the races seen
//! play them, races in the shares the classes seen are played by them, so a rare combination
//! (Undead Paladins, Skyborne Shamans) is not taken for a race or class restriction. A faction none
//! of whose races was seen is judged as a whole, never race by race. Characters are
//! counted as distinct contributors, not sessions (see characters.rs).
//!
//! Below MIN_SIGHTINGS nothing is decided and the base data stays. When everything stays allowed,
//! 0 is exported, which overrides a wrong base mask.

use super::characters::CharacterValue;
use crate::aggregate::Num;
use indexmap::{IndexMap, IndexSet};

/// Sightings per (raceId, classId), in first-seen order (TS keys them `"<raceId>:<classId>"`).
pub type CharacterCounts = IndexMap<CharacterValue, usize>;

const MIN_SIGHTINGS: usize = 20;
// Backtested in TS against Questie's Classic masks: with these, the only Classic restrictions
// contradicted are quests Forever moved to the other faction, starting-area quests only one race
// does, and a profession quest.
const EXPECTED_MIN: f64 = 8.0;
const LEVEL_BAND: f64 = 5.0;

/// QuestieDB raceMaskById (src/corrections/enum/expansions.lua): (raceId, bit). Added, not OR-ed,
/// as TS adds them (JavaScript's bitwise operators truncate to 32 bits), and Skyborne uses bits 32
/// and 33.
const RACE_MASKS: [(f64, f64); 17] = [
    (1.0, 1.0),
    (2.0, 2.0),
    (3.0, 4.0),
    (4.0, 8.0),
    (5.0, 16.0),
    (6.0, 32.0),
    (7.0, 64.0),
    (8.0, 128.0),
    (9.0, 256.0),
    (10.0, 512.0),
    (11.0, 1024.0),
    (22.0, 2097152.0),
    (24.0, 8388608.0),
    (25.0, 16777216.0),
    (26.0, 33554432.0),
    (95.0, 4294967296.0),
    (96.0, 8589934592.0),
];

/// The race's QuestieDB bit; None for a race QuestieDB has none for.
fn race_mask(race_id: f64) -> Option<f64> {
    RACE_MASKS.iter().find(|&&(id, _)| id == race_id).map(|&(_, mask)| mask)
}

fn class_mask(class_id: f64) -> f64 {
    2f64.powf(class_id - 1.0)
}

fn race_of(key: &CharacterValue) -> Num {
    key.0
}

fn class_of(key: &CharacterValue) -> Num {
    key.1
}

/// How many characters of each race and class were played at each level.
pub struct CharacterPopulation {
    levels: IndexMap<i64, CharacterCounts>,
    races: IndexSet<Num>,
    classes: IndexSet<Num>,
}

impl CharacterPopulation {
    pub fn new(levels: IndexMap<i64, CharacterCounts>) -> CharacterPopulation {
        let mut races = IndexSet::new();
        let mut classes = IndexSet::new();
        for counts in levels.values() {
            for (key, &count) in counts {
                if count == 0 {
                    continue;
                }
                races.insert(race_of(key));
                classes.insert(class_of(key));
            }
        }
        CharacterPopulation { levels, races, classes }
    }

    /// Characters per race and class within LEVEL_BAND levels of `level`, or at every level when it
    /// is unknown.
    fn around(&self, level: Option<f64>) -> CharacterCounts {
        let mut counts = CharacterCounts::new();
        for (&character_level, level_counts) in &self.levels {
            if level.is_some_and(|level| (character_level as f64 - level).abs() > LEVEL_BAND) {
                continue;
            }
            for (&key, &count) in level_counts {
                *counts.entry(key).or_default() += count;
            }
        }
        counts
    }
}

/// A quest's masks: Some(0) for every race (class), Some(mask), or None to keep the base data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterRequirements {
    pub required_races: Option<f64>,
    pub required_classes: Option<f64>,
}

/// The races of each faction (QuestieDB ALL_ALLIANCE / ALL_HORDE for Forever).
const FACTIONS: [[f64; 5]; 2] = [[1.0, 3.0, 4.0, 7.0, 95.0], [2.0, 5.0, 6.0, 8.0, 96.0]];

/// TS `expectedSightings`: the sightings expected of groups (races, or classes) by the sightings
/// of the other kind. Each race seen with the quest is expected to bring every class in the share
/// that race plays it, and each class seen every race in the share that class is played by it. So
/// a class the races seen hardly play (Skyborne Shamans) is not expected, however common it is
/// among other races.
struct ExpectedSightings<'a> {
    around: &'a CharacterCounts,
    group_of: fn(&CharacterValue) -> Num,
    other_of: fn(&CharacterValue) -> Num,
    /// Group of the other kind -> its sightings.
    seen_by_other: IndexMap<Num, usize>,
    /// Group of the other kind -> its characters around the quest's level.
    characters_by_other: IndexMap<Num, usize>,
}

impl<'a> ExpectedSightings<'a> {
    fn new(
        sightings: &CharacterCounts,
        around: &'a CharacterCounts,
        group_of: fn(&CharacterValue) -> Num,
        other_of: fn(&CharacterValue) -> Num,
    ) -> ExpectedSightings<'a> {
        let mut seen_by_other: IndexMap<Num, usize> = IndexMap::new();
        for (key, &count) in sightings {
            *seen_by_other.entry(other_of(key)).or_default() += count;
        }
        let mut characters_by_other: IndexMap<Num, usize> = IndexMap::new();
        for (key, &count) in around {
            *characters_by_other.entry(other_of(key)).or_default() += count;
        }
        ExpectedSightings {
            around,
            group_of,
            other_of,
            seen_by_other,
            characters_by_other,
        }
    }

    /// The sightings expected of `groups` together.
    fn of(&self, groups: &[Num]) -> f64 {
        let mut expected = 0.0;
        for (key, &count) in self.around {
            let other = (self.other_of)(key);
            let Some(&seen) = self.seen_by_other.get(&other) else { continue };
            if !groups.contains(&(self.group_of)(key)) {
                continue;
            }
            expected += (seen as f64 * count as f64) / self.characters_by_other[&other] as f64;
        }
        expected
    }
}

/// The groups of `universe` that stay allowed: those seen, and those expected fewer than
/// EXPECTED_MIN times. With `blocks` (the races of each faction), a block none of whose groups was
/// seen is judged as a whole: characters of one faction either go somewhere or not, and judging its
/// races one by one would cut a few of them out of a quest the faction can take.
fn allowed_groups(seen: &IndexSet<Num>, universe: &IndexSet<Num>, expected: &ExpectedSightings, blocks: &[[f64; 5]]) -> IndexSet<Num> {
    let mut allowed = IndexSet::new();
    let in_block: IndexSet<Num> = blocks.iter().flatten().map(|&group| Num(group)).collect();
    for block in blocks {
        let members: Vec<Num> = block.iter().map(|&group| Num(group)).filter(|group| universe.contains(group)).collect();
        if members.iter().any(|group| seen.contains(group)) {
            allowed.extend(
                members
                    .into_iter()
                    .filter(|group| seen.contains(group) || expected.of(&[*group]) < EXPECTED_MIN),
            );
        } else if expected.of(&members) < EXPECTED_MIN {
            allowed.extend(members);
        }
    }
    for &group in universe {
        if !in_block.contains(&group) && (seen.contains(&group) || expected.of(&[group]) < EXPECTED_MIN) {
            allowed.insert(group);
        }
    }
    allowed
}

fn mask_of(allowed: &IndexSet<Num>, universe: &IndexSet<Num>, mask_for: impl Fn(f64) -> f64) -> f64 {
    if universe.iter().all(|id| allowed.contains(id)) {
        return 0.0;
    }
    allowed.iter().fold(0.0, |mask, id| mask + mask_for(id.0))
}

/// TS `mergeCharacterRequirements`: from the races and classes of the characters that saw the
/// quest (`sightings`), the characters played at each level (`population`, from every session)
/// and the quest's level, whose surroundings the shares come from.
pub fn merge_character_requirements(sightings: &CharacterCounts, population: &CharacterPopulation, quest_level: Option<f64>) -> CharacterRequirements {
    let total: usize = sightings.values().sum();
    if total < MIN_SIGHTINGS {
        return CharacterRequirements {
            required_races: None,
            required_classes: None,
        };
    }

    let around = population.around(quest_level);
    // A race or class seen with the quest belongs in the mask even if no level sample had it.
    let known_population_races = population.races.iter().copied().filter(|race| race_mask(race.0).is_some());
    let race_universe: IndexSet<Num> = known_population_races.chain(sightings.keys().map(race_of)).collect();
    let class_universe: IndexSet<Num> = population.classes.iter().copied().chain(sightings.keys().map(class_of)).collect();
    let mut seen_races = IndexSet::new();
    let mut seen_classes = IndexSet::new();
    for (key, &count) in sightings {
        if count == 0 {
            continue;
        }
        seen_races.insert(race_of(key));
        seen_classes.insert(class_of(key));
    }
    let expected_races = ExpectedSightings::new(sightings, &around, race_of, class_of);
    let expected_classes = ExpectedSightings::new(sightings, &around, class_of, race_of);
    let races = allowed_groups(&seen_races, &race_universe, &expected_races, &FACTIONS);
    let classes = allowed_groups(&seen_classes, &class_universe, &expected_classes, &[]);
    // A race without a QuestieDB bit cannot be named in a mask: other characters of it are ignored,
    // but when one saw the quest, no race mask is decided.
    let known_races = race_universe.iter().all(|race| race_mask(race.0).is_some());
    let bit_of = |race_id: f64| race_mask(race_id).expect("every race of a known universe has a bit");
    CharacterRequirements {
        required_races: known_races.then(|| mask_of(&races, &race_universe, bit_of)),
        required_classes: Some(mask_of(&classes, &class_universe, class_mask)),
    }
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
    const MAGE: f64 = 8.0;
    const PRIEST: f64 = 5.0;
    const ALLIANCE: [f64; 5] = [HUMAN, DWARF, NIGHT_ELF, GNOME, SKYBORNE_ALLIANCE];
    const HORDE: [f64; 5] = [ORC, UNDEAD, TAUREN, TROLL, SKYBORNE_HORDE];
    const CLASSES: [f64; 4] = [WARRIOR, PALADIN, MAGE, PRIEST];
    /// QuestieDB raceKeys.ALL_ALLIANCE for Forever: the Classic races plus Skyborne.
    const ALL_ALLIANCE: f64 = 1.0 + 4.0 + 8.0 + 64.0 + 4294967296.0;

    fn key(race_id: f64, class_id: f64) -> CharacterValue {
        (Num(race_id), Num(class_id))
    }

    fn every_race() -> Vec<f64> {
        ALLIANCE.iter().chain(&HORDE).copied().collect()
    }

    /// `per_cell` characters of every race and class at level 10.
    fn level_counts(per_cell: impl Fn(f64, f64) -> usize) -> CharacterCounts {
        every_race()
            .into_iter()
            .flat_map(|race_id| CLASSES.map(|class_id| (key(race_id, class_id), per_cell(race_id, class_id))))
            .collect()
    }

    fn population(per_cell: impl Fn(f64, f64) -> usize) -> CharacterPopulation {
        CharacterPopulation::new(IndexMap::from([(10, level_counts(per_cell))]))
    }

    /// `count` sightings of every race and class combination given.
    fn sightings(races: &[f64], classes: &[f64], count: usize) -> CharacterCounts {
        races
            .iter()
            .flat_map(|&race_id| classes.iter().map(move |&class_id| (key(race_id, class_id), count)))
            .collect()
    }

    fn even() -> CharacterPopulation {
        population(|_, _| 100)
    }

    fn merged(races: Option<f64>, classes: Option<f64>) -> CharacterRequirements {
        CharacterRequirements {
            required_races: races,
            required_classes: classes,
        }
    }

    #[test]
    fn decides_nothing_with_fewer_than_20_sightings() {
        assert_eq!(
            merge_character_requirements(&sightings(&[HUMAN], &[MAGE], 19), &even(), Some(10.0)),
            merged(None, None)
        );
    }

    #[test]
    fn allows_every_race_and_class_when_all_were_seen() {
        let all = sightings(&every_race(), &CLASSES, 1);
        assert_eq!(merge_character_requirements(&all, &even(), Some(10.0)), merged(Some(0.0), Some(0.0)));
    }

    #[test]
    fn restricts_to_the_class_seen_when_the_others_were_expected_often_but_never_seen() {
        let mages = sightings(&every_race(), &[MAGE], 4);
        assert_eq!(merge_character_requirements(&mages, &even(), Some(10.0)), merged(Some(0.0), Some(128.0)));
    }

    #[test]
    fn keeps_a_class_allowed_that_was_expected_fewer_than_8_times() {
        // 30 Mage sightings: each other class was expected 7.5 times.
        let mages = sightings(&every_race(), &[MAGE], 3);
        assert_eq!(merge_character_requirements(&mages, &even(), Some(10.0)).required_classes, Some(0.0));
    }

    #[test]
    fn restricts_to_a_faction_whose_races_were_seen_keeping_its_skyborne_bit() {
        let alliance = sightings(&ALLIANCE, &CLASSES, 3);
        assert_eq!(
            merge_character_requirements(&alliance, &even(), Some(10.0)),
            merged(Some(ALL_ALLIANCE), Some(0.0))
        );
    }

    #[test]
    fn keeps_a_race_allowed_that_was_never_seen_but_expected_less_than_5_times() {
        // 60 Alliance sightings: Gnomes are about 1 in 200 characters here, so 0.3 were expected.
        let rare_gnomes = population(|race_id, _| if race_id == GNOME { 4 } else { 100 });
        let seen = sightings(&[HUMAN, DWARF, NIGHT_ELF, SKYBORNE_ALLIANCE], &[MAGE, PRIEST, WARRIOR], 5);
        assert_eq!(merge_character_requirements(&seen, &rare_gnomes, Some(10.0)).required_races, Some(ALL_ALLIANCE));
    }

    #[test]
    fn judges_races_only_by_the_characters_of_the_allowed_classes() {
        // An Undead Paladin quest: few Undead play Paladins, many play other classes.
        let few_undead_paladins = population(|race_id, class_id| if race_id == UNDEAD && class_id != PALADIN { 1000 } else { 100 });
        let seen = sightings(&[UNDEAD], &[PALADIN], 100);
        assert_eq!(
            merge_character_requirements(&seen, &few_undead_paladins, Some(10.0)),
            merged(Some(16.0), Some(2.0))
        );
    }

    #[test]
    fn decides_no_race_mask_when_a_race_seen_with_the_quest_has_no_questiedb_race_bit() {
        let seen = sightings(&[HUMAN, 70.0], &[MAGE], 15);
        assert_eq!(merge_character_requirements(&seen, &even(), Some(10.0)).required_races, None);
    }

    #[test]
    fn ignores_races_without_a_questiedb_race_bit_that_only_other_characters_had() {
        let mut counts = level_counts(|_, _| 100);
        counts.insert(key(70.0, MAGE), 1000);
        let with_unknown_race = CharacterPopulation::new(IndexMap::from([(10, counts)]));
        let all = sightings(&every_race(), &CLASSES, 1);
        assert_eq!(merge_character_requirements(&all, &with_unknown_race, Some(10.0)).required_races, Some(0.0));
    }

    #[test]
    fn excludes_a_faction_none_of_whose_races_was_seen_only_as_a_whole() {
        // 30 Alliance sightings: the Horde was expected 15 times, each Horde race only 3 times.
        let alliance = sightings(&ALLIANCE, &[MAGE, PRIEST, WARRIOR], 2);
        assert_eq!(merge_character_requirements(&alliance, &even(), Some(10.0)).required_races, Some(ALL_ALLIANCE));
    }

    #[test]
    fn keeps_a_faction_none_of_whose_races_was_seen_when_it_was_expected_too_rarely_as_a_whole() {
        let few_horde = population(|race_id, _| if HORDE.contains(&race_id) { 5 } else { 100 });
        let alliance = sightings(&ALLIANCE, &[MAGE, PRIEST, WARRIOR], 2);
        assert_eq!(merge_character_requirements(&alliance, &few_horde, Some(10.0)).required_races, Some(0.0));
    }

    #[test]
    fn weighs_each_class_by_the_races_seen_so_a_class_the_races_seen_hardly_play_is_not_expected() {
        // A Skyborne Alliance quest with a few Human visitors: Skyborne play no Priests, Humans do.
        let no_skyborne_priests = population(|race_id, class_id| if race_id == SKYBORNE_ALLIANCE && class_id == PRIEST { 0 } else { 100 });
        let mut seen = sightings(&[SKYBORNE_ALLIANCE], &[MAGE, WARRIOR, PALADIN], 30);
        seen.extend(sightings(&[HUMAN], &[MAGE], 2));
        assert_eq!(
            merge_character_requirements(&seen, &no_skyborne_priests, Some(10.0)).required_classes,
            Some(0.0)
        );
    }

    #[test]
    fn keeps_a_race_allowed_that_rarely_plays_the_quests_class() {
        // A Paladin quest seen by 40 Human and Dwarf Paladins. Among Paladins, Undead are 2 in
        // 202, so 0.4 were expected; among all characters they would have been 11 in 40.
        let rare_undead_paladins = CharacterPopulation::new(IndexMap::from([(
            10,
            [HUMAN, DWARF, UNDEAD]
                .into_iter()
                .flat_map(|race_id| CLASSES.map(|class_id| (key(race_id, class_id), if race_id == UNDEAD && class_id == PALADIN { 2 } else { 100 })))
                .collect(),
        )]));
        let seen = sightings(&[HUMAN, DWARF], &[PALADIN], 20);
        assert_eq!(
            merge_character_requirements(&seen, &rare_undead_paladins, Some(10.0)),
            merged(Some(0.0), Some(2.0))
        );
    }

    #[test]
    fn only_counts_characters_within_5_levels_of_the_quest() {
        // Every class plays at level 10, only Mages at level 40.
        let mages: CharacterCounts = every_race().into_iter().map(|race_id| (key(race_id, MAGE), 100)).collect();
        let levels = CharacterPopulation::new(IndexMap::from([(10, level_counts(|_, _| 100)), (40, mages)]));
        // 40 Mage sightings: counting every level, each other class would be expected 8 times.
        let seen = sightings(&every_race(), &[MAGE], 4);
        assert_eq!(merge_character_requirements(&seen, &levels, Some(40.0)).required_classes, Some(0.0));
        // At level 10 the other classes were expected and never seen.
        assert_eq!(merge_character_requirements(&seen, &levels, Some(10.0)).required_classes, Some(128.0));
    }

    #[test]
    fn keeps_a_race_seen_with_the_quest_that_no_level_sample_had() {
        // Orcs were expected 10 times and are excluded; the Gnomes seen stay in the mask.
        let humans_and_orcs = CharacterPopulation::new(IndexMap::from([(10, IndexMap::from([(key(HUMAN, MAGE), 100), (key(ORC, MAGE), 100)]))]));
        let seen = sightings(&[HUMAN, GNOME], &[MAGE], 10);
        assert_eq!(
            merge_character_requirements(&seen, &humans_and_orcs, Some(10.0)).required_races,
            Some(1.0 + 64.0)
        );
    }
}
