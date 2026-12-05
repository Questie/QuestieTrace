//! The race and class of characters, for questKeys.requiredRaces and questKeys.requiredClasses
//! (Questie fields 6 and 7), merged in character_requirements.rs. Port of
//! `extract/observers/quest/questCharacters.ts` and `characterLevels.ts`.
//!
//! - Quest characters: the characters that saw a quest. A quest is only offered to, accepted,
//!   carried or turned in by characters that may take it, so every sighting proves its race and
//!   class allowed. entityId: the quest; once per quest and session.
//! - Character levels: the characters played at each level, against which a race or class that
//!   never saw a quest is told from one that may not take it. entityId: the character's level;
//!   once per level the session's UnitLevel("player") stream had.

use super::character_requirements::CharacterCounts;
use super::required_races::quest_sightings;
use crate::aggregate::Num;
use crate::memory::MAP_ENTRY_OVERHEAD;
use crate::observation::{Confidence, Observation};
use crate::probes::player_character_at;
use indexmap::IndexMap;
use rustc_hash::FxHashSet;
use trace_data::stream::{entry_t, entry_v, get_stream};
use trace_data::{KeyRef, Session, Value};

/// (raceId, classId) of `UnitRace` / `UnitClass("player")`. JS shape `[raceId, classId]`.
pub type CharacterValue = (Num, Num);

/// A contributor of sessions, as the fold numbers them: the pseudonymous contributor of the
/// session's submission, or the session itself when its submission names none.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContributorId(pub u32);

/// What the fold keeps of a character field: per entity, each character (race and class) seen and
/// its distinct contributors, all in first-seen order. A character is played in many sessions,
/// high-level ones most of all, so a contributor stands in for a character (TS: the scalar
/// summary's `contributorCount` of `CONTRIBUTOR_FIELDS`, the only part of it these fields use).
#[derive(Default)]
pub struct CharacterTally {
    entities: IndexMap<i64, IndexMap<CharacterValue, FxHashSet<ContributorId>>>,
}

impl CharacterTally {
    /// Adds one session's observations, all of `contributor`.
    pub fn add(&mut self, observations: Vec<Observation<CharacterValue>>, contributor: ContributorId) {
        for obs in observations {
            self.entities
                .entry(obs.entity_id)
                .or_default()
                .entry(obs.value)
                .or_default()
                .insert(contributor);
        }
    }

    /// Per entity, its characters' distinct contributors per (raceId, classId).
    pub fn counts(&self) -> impl Iterator<Item = (i64, CharacterCounts)> + '_ {
        self.entities.iter().map(|(&id, characters)| {
            (
                id,
                characters.iter().map(|(&character, contributors)| (character, contributors.len())).collect(),
            )
        })
    }

    /// (characters, approximate bytes) held.
    pub fn memory(&self) -> (usize, usize) {
        let mut rows = 0;
        let mut bytes = 0;
        for characters in self.entities.values() {
            rows += characters.len();
            bytes += MAP_ENTRY_OVERHEAD + std::mem::size_of::<(i64, IndexMap<CharacterValue, FxHashSet<ContributorId>>)>();
            for contributors in characters.values() {
                bytes += MAP_ENTRY_OVERHEAD + std::mem::size_of::<(CharacterValue, FxHashSet<ContributorId>)>();
                bytes += contributors.capacity() * (std::mem::size_of::<ContributorId>() + 1);
            }
        }
        (rows, bytes)
    }
}

/// TS `observeQuestCharacters`: the character's race and class for every quest the session saw,
/// once per quest.
pub fn observe_quest_characters(session: &Session) -> Vec<Observation<CharacterValue>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<Num> = FxHashSet::default();
    for (quest_id, t) in quest_sightings(session) {
        if seen.contains(&Num(quest_id)) {
            continue;
        }
        let Some((race_id, class_id)) = player_character_at(session, t) else {
            continue;
        };
        seen.insert(Num(quest_id));
        observations.push(Observation::new(quest_id as i64, (Num(race_id), Num(class_id)), Confidence::High, t));
    }
    observations
}

/// TS `observeCharacterLevels`: the character's race and class once for every level it had in the
/// session.
pub fn observe_character_levels(session: &Session) -> Vec<Observation<CharacterValue>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<i64> = FxHashSet::default();
    for entry in get_stream(session, "UnitLevel", &[KeyRef::Str("player")]).unwrap_or(&[]) {
        let Some(level) = entry_v(entry).and_then(Value::as_num) else { continue };
        if level.fract() != 0.0 || level <= 0.0 || seen.contains(&(level as i64)) {
            continue;
        }
        let t = entry_t(entry);
        let Some((race_id, class_id)) = player_character_at(session, t) else {
            continue;
        };
        seen.insert(level as i64);
        observations.push(Observation::new(level as i64, (Num(race_id), Num(class_id)), Confidence::High, t));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};

    fn undead_paladin() -> Json {
        json!({
            "UnitRace": { "player": stream([(0.0, json!({ "n": 3, "1": "Undead", "2": "Scourge", "3": 5 }))]) },
            "UnitClass": { "player": stream([(0.0, json!({ "n": 3, "1": "Paladin", "2": "PALADIN", "3": 2 }))]) },
        })
    }

    fn with(mut functions: Json, more: Json) -> Json {
        for (name, value) in more.as_object().expect("functions").clone() {
            functions[name] = value;
        }
        functions
    }

    fn ids(observations: Vec<Observation<CharacterValue>>) -> Vec<(i64, (f64, f64))> {
        observations.into_iter().map(|obs| (obs.entity_id, (obs.value.0 .0, obs.value.1 .0))).collect()
    }

    #[test]
    fn tallies_the_distinct_contributors_of_each_character() {
        let undead_paladin = (Num(5.0), Num(2.0));
        let seen = || vec![Observation::new(90902, undead_paladin, Confidence::High, 1.0)];
        let mut tally = CharacterTally::default();
        for contributor in [1, 1, 2, 3] {
            tally.add(seen(), ContributorId(contributor));
        }
        let counts: Vec<(i64, CharacterCounts)> = tally.counts().collect();
        assert_eq!(counts, [(90902, IndexMap::from([(undead_paladin, 3)]))]);
    }

    #[test]
    fn records_the_race_and_class_of_the_character_for_every_quest_the_session_saw_once_per_quest() {
        let functions = with(
            undead_paladin(),
            json!({
                "GetQuestID": stream([(2.0, json!(90902))]),
                "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 90903 }]))]),
                "QuestLog": stream([(4.0, json!([90902]))]),
            }),
        );
        let session = session_json(functions, vec![event(5.0, "QUEST_ACCEPTED", packed(&[json!(90902)]))]);
        assert_eq!(
            ids(with_session(&session, observe_quest_characters)),
            [(90902, (5.0, 2.0)), (90903, (5.0, 2.0))]
        );
    }

    #[test]
    fn records_no_quest_character_when_the_race_or_class_is_unknown() {
        let functions = json!({
            "UnitRace": undead_paladin()["UnitRace"].clone(),
            "GetQuestID": stream([(2.0, json!(90902))]),
        });
        assert_eq!(ids(with_session(&session_json(functions, vec![]), observe_quest_characters)), []);
    }

    #[test]
    fn records_the_race_and_class_of_the_character_once_for_every_level_it_had_in_the_session() {
        let levels = stream([(0.0, json!(11)), (50.0, json!(12)), (70.0, json!(12)), (90.0, json!(13))]);
        let functions = with(undead_paladin(), json!({ "UnitLevel": { "player": levels } }));
        assert_eq!(
            ids(with_session(&session_json(functions, vec![]), observe_character_levels)),
            [(11, (5.0, 2.0)), (12, (5.0, 2.0)), (13, (5.0, 2.0))]
        );
    }

    #[test]
    fn records_no_level_without_the_characters_level() {
        assert_eq!(ids(with_session(&session_json(undead_paladin(), vec![]), observe_character_levels)), []);
    }
}
