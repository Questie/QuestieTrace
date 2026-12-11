//! questKeys.requiredSkill - Questie field 18. Observed in characters.rs (quest professions).
//!
//! A quest every character that accepted it took with the same profession needs it, once enough
//! characters accepted it that some without the profession would have been among them: the
//! characters' contributors, times the share of all acceptances made without it, must reach
//! [`MIN_EXPECTED_SIGHTINGS`]. The skill required is the lowest one seen at an acceptance, down to
//! a multiple of [`SKILL_STEP`].
//!
//! Every race and class can learn every profession, so the classes that took such a quest are
//! only those that took up the profession: it gets no class mask (character_requirements.rs).

use crate::memory::MAP_ENTRY_OVERHEAD;
use crate::merge::quest::character_requirements::MIN_EXPECTED_SIGHTINGS;
use crate::merge::sessions::ContributorId;
use crate::observation::Observation;
use crate::observers::quest::characters::ProfessionsValue;
use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};

/// Required skills are written in steps of this many points (226 seen is 225 required).
const SKILL_STEP: f64 = 5.0;

/// The acceptances of one quest.
#[derive(Default)]
struct QuestProfessions {
    acceptances: usize,
    contributors: FxHashSet<ContributorId>,
    /// Skill line -> (acceptances with it, the lowest skill seen).
    skills: FxHashMap<i64, (usize, f64)>,
}

/// What the fold keeps of the quest professions: per quest, its acceptances, and across all
/// quests, the acceptances with each profession.
#[derive(Default)]
pub struct ProfessionTally {
    quests: IndexMap<i64, QuestProfessions>,
    acceptances: usize,
    /// Skill line -> acceptances with it, of every quest.
    skills: FxHashMap<i64, usize>,
}

impl ProfessionTally {
    /// Adds one session's observations, all of `contributor`.
    pub fn add(&mut self, observations: Vec<Observation<ProfessionsValue>>, contributor: ContributorId) {
        for obs in observations {
            let quest = self.quests.entry(obs.entity_id).or_default();
            quest.acceptances += 1;
            quest.contributors.insert(contributor);
            self.acceptances += 1;
            for (at, &(line, level)) in obs.value.iter().enumerate() {
                if obs.value[..at].iter().any(|(earlier, _)| *earlier == line) {
                    continue;
                }
                let line = line.0 as i64;
                let skill = quest.skills.entry(line).or_insert((0, level.0));
                skill.0 += 1;
                skill.1 = skill.1.min(level.0);
                *self.skills.entry(line).or_default() += 1;
            }
        }
    }

    /// Per quest that needs a profession, (skill line, skill).
    pub fn required_skills(&self) -> IndexMap<i64, (f64, f64)> {
        let share = |line: i64| self.skills.get(&line).copied().unwrap_or(0) as f64 / self.acceptances as f64;
        self.quests
            .iter()
            .filter_map(|(&quest_id, quest)| {
                let (line, (_, lowest)) = quest
                    .skills
                    .iter()
                    .filter(|(&line, &(count, _))| {
                        count == quest.acceptances && quest.contributors.len() as f64 * (1.0 - share(line)) >= MIN_EXPECTED_SIGHTINGS
                    })
                    .min_by(|a, b| share(*a.0).total_cmp(&share(*b.0)).then(a.0.cmp(b.0)))?;
                let skill = ((lowest / SKILL_STEP).floor() * SKILL_STEP).max(1.0);
                Some((quest_id, (*line as f64, skill)))
            })
            .collect()
    }

    /// (quests, approximate bytes) held.
    pub fn memory(&self) -> (usize, usize) {
        let mut bytes = 0;
        for quest in self.quests.values() {
            bytes += MAP_ENTRY_OVERHEAD + std::mem::size_of::<(i64, QuestProfessions)>();
            bytes += quest.contributors.capacity() * (std::mem::size_of::<ContributorId>() + 1);
            bytes += quest.skills.capacity() * (std::mem::size_of::<(i64, (usize, f64))>() + 1);
        }
        (self.quests.len(), bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Num;
    use crate::observation::Confidence;

    const LEATHERWORKING: f64 = 165.0;
    const HERBALISM: f64 = 182.0;
    const COOKING: f64 = 185.0;

    fn accepted(quest_id: i64, professions: &[(f64, f64)]) -> Vec<Observation<ProfessionsValue>> {
        let value = professions.iter().map(|&(line, level)| (Num(line), Num(level))).collect();
        vec![Observation::new(quest_id, value, Confidence::High, 1.0)]
    }

    /// `count` contributors accepting `quest_id` with `professions`, numbered from `first`.
    fn add(tally: &mut ProfessionTally, quest_id: i64, professions: &[(f64, f64)], count: u32, first: u32) {
        for contributor in first..first + count {
            tally.add(accepted(quest_id, professions), ContributorId(contributor));
        }
    }

    /// Characters accepting quest 1, half of them cooks, none with another profession.
    fn with_others() -> ProfessionTally {
        let mut tally = ProfessionTally::default();
        add(&mut tally, 1, &[(COOKING, 50.0)], 450, 0);
        add(&mut tally, 1, &[], 450, 450);
        tally
    }

    #[test]
    fn requires_the_profession_every_character_that_accepted_the_quest_had_at_the_lowest_skill_seen() {
        // 90854 Leather for Inclement Weather: the lowest leatherworking seen was 226.
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0), (COOKING, 1.0)], 30, 1000);
        add(&mut tally, 90854, &[(LEATHERWORKING, 300.0), (HERBALISM, 1.0)], 10, 2000);
        assert_eq!(tally.required_skills(), IndexMap::from([(90854, (LEATHERWORKING, 225.0))]));
    }

    #[test]
    fn requires_no_profession_when_one_character_that_accepted_the_quest_lacked_it() {
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0)], 30, 1000);
        add(&mut tally, 90854, &[], 1, 2000);
        assert_eq!(tally.required_skills(), IndexMap::new());
    }

    #[test]
    fn requires_no_profession_before_characters_without_it_were_expected_among_those_that_accepted_the_quest() {
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0)], 10, 1000);
        assert_eq!(tally.required_skills(), IndexMap::new());
        // Cooking is common: 15 cooks are no sign that the quest needs it.
        add(&mut tally, 2, &[(COOKING, 75.0)], 15, 3000);
        assert!(!tally.required_skills().contains_key(&2));
    }

    #[test]
    fn requires_a_skill_of_at_least_1() {
        let mut tally = with_others();
        add(&mut tally, 2, &[(HERBALISM, 3.0)], 20, 1000);
        assert_eq!(tally.required_skills(), IndexMap::from([(2, (HERBALISM, 1.0))]));
    }
}
