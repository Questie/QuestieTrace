//! The characters seen with each quest, and at each level, as the fold collects them: the
//! contributors that saw each race and class. Merged in character_requirements.rs.

use crate::memory::MAP_ENTRY_OVERHEAD;
use crate::merge::quest::character_requirements::CharacterCounts;
use crate::merge::sessions::ContributorId;
use crate::observation::Observation;
use crate::observers::quest::characters::CharacterValue;
use indexmap::IndexMap;
use rustc_hash::FxHashSet;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Num;
    use crate::observation::Confidence;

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
}
