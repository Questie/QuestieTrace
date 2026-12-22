//! questKeys.requiredSkill - Questie field 18. Observed in characters.rs (quest professions).
//!
//! A quest every character that accepted it took with the same profession needs it, once enough
//! characters accepted it that some without the profession would have been among them: the
//! characters' contributors, times the share of the acceptances at the same character level made
//! without it, must reach [`MIN_EXPECTED_SIGHTINGS`]. The level matters: nearly every high-level
//! character cooks. The skill required is the lowest one seen at an acceptance, down to a multiple
//! of [`SKILL_STEP`]. Only [`PROFESSIONS`] count: GetProfessions also lists class skills such as
//! Poisons.
//!
//! Every race and class can learn every profession, so the races and classes that took such a
//! quest are only those that took up the profession (character_requirements.rs).

use crate::memory::MAP_ENTRY_OVERHEAD;
use crate::merge::quest::character_requirements::MIN_EXPECTED_SIGHTINGS;
use crate::merge::sessions::ContributorId;
use crate::observation::Observation;
use crate::observers::quest::characters::ProfessionsValue;
use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};

/// Required skills are written in steps of this many points (226 seen is 225 required).
const SKILL_STEP: f64 = 5.0;

/// The skill lines of professions: First Aid, Blacksmithing, Leatherworking, Alchemy, Herbalism,
/// Cooking, Mining, Tailoring, Engineering, Enchanting, Fishing, Skinning, Jewelcrafting,
/// Inscription and Archaeology.
const PROFESSIONS: [i64; 15] = [129, 164, 165, 171, 182, 185, 186, 197, 202, 333, 356, 393, 755, 773, 794];

/// A profession a quest needs, with what decided it (requiredSkill-review.json).
#[derive(Clone, Debug, PartialEq)]
pub struct RequiredSkill {
    pub skill_line: f64,
    /// The lowest skill seen, down to a multiple of [`SKILL_STEP`].
    pub skill: f64,
    pub acceptances: usize,
    pub contributors: usize,
    /// Characters, by their contributors, expected without the profession.
    pub expected_without: f64,
    /// Per character level of the quest's acceptances, ascending.
    pub levels: Vec<LevelShare>,
}

/// The acceptances of a quest at one character level, and the share of all acceptances at that
/// level made with the profession.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelShare {
    pub level: i64,
    pub acceptances: usize,
    pub share_with: f64,
}

/// The acceptances of one quest.
#[derive(Default)]
struct QuestProfessions {
    contributors: FxHashSet<ContributorId>,
    /// Character level -> acceptances.
    levels: FxHashMap<i64, usize>,
    /// Skill line -> (acceptances with it, the lowest skill seen).
    skills: FxHashMap<i64, (usize, f64)>,
}

impl QuestProfessions {
    fn acceptances(&self) -> usize {
        self.levels.values().sum()
    }
}

/// What the fold keeps of the quest professions: per quest, its acceptances, and across all
/// quests, the acceptances at each character level, with each profession.
#[derive(Default)]
pub struct ProfessionTally {
    quests: IndexMap<i64, QuestProfessions>,
    /// Character level -> acceptances.
    levels: FxHashMap<i64, usize>,
    /// (character level, skill line) -> acceptances with it.
    skills: FxHashMap<(i64, i64), usize>,
}

impl ProfessionTally {
    /// Adds one session's observations, all of `contributor`.
    pub fn add(&mut self, observations: Vec<Observation<ProfessionsValue>>, contributor: ContributorId) {
        for obs in observations {
            let level = obs.value.level.0 as i64;
            let quest = self.quests.entry(obs.entity_id).or_default();
            quest.contributors.insert(contributor);
            *quest.levels.entry(level).or_default() += 1;
            *self.levels.entry(level).or_default() += 1;
            let skills = &obs.value.skills;
            for (at, &(line, skill)) in skills.iter().enumerate() {
                let line_id = line.0 as i64;
                if !PROFESSIONS.contains(&line_id) || skills[..at].iter().any(|(earlier, _)| *earlier == line) {
                    continue;
                }
                let seen = quest.skills.entry(line_id).or_insert((0, skill.0));
                seen.0 += 1;
                seen.1 = seen.1.min(skill.0);
                *self.skills.entry((level, line_id)).or_default() += 1;
            }
        }
    }

    /// The share of all acceptances at `level` made with the profession `line`. Only asked for the
    /// levels of a quest's acceptances, which are among all, so never of none.
    fn share_with(&self, level: i64, line: i64) -> f64 {
        let all = self.levels.get(&level).copied().unwrap_or(0) as f64;
        self.skills.get(&(level, line)).copied().unwrap_or(0) as f64 / all
    }

    /// Of the characters that accepted `quest`, by their contributors, how many were expected
    /// without the profession `line`: at each level, its share of the acceptances without it.
    fn expected_without(&self, quest: &QuestProfessions, line: i64) -> f64 {
        let without: f64 = quest
            .levels
            .iter()
            .map(|(&level, &count)| count as f64 * (1.0 - self.share_with(level, line)))
            .sum();
        without * quest.contributors.len() as f64 / quest.acceptances() as f64
    }

    /// Per quest that needs a profession, which and why.
    pub fn required_skills(&self) -> IndexMap<i64, RequiredSkill> {
        self.quests
            .iter()
            .filter_map(|(&quest_id, quest)| {
                let acceptances = quest.acceptances();
                let (line, lowest, expected_without) = quest
                    .skills
                    .iter()
                    .filter(|(_, &(count, _))| count == acceptances)
                    .map(|(&line, &(_, lowest))| (line, lowest, self.expected_without(quest, line)))
                    .filter(|&(_, _, expected)| expected >= MIN_EXPECTED_SIGHTINGS)
                    .max_by(|a, b| a.2.total_cmp(&b.2).then(b.0.cmp(&a.0)))?;
                let mut levels: Vec<LevelShare> = quest
                    .levels
                    .iter()
                    .map(|(&level, &acceptances)| LevelShare {
                        level,
                        acceptances,
                        share_with: self.share_with(level, line),
                    })
                    .collect();
                levels.sort_by_key(|share| share.level);
                Some((
                    quest_id,
                    RequiredSkill {
                        skill_line: line as f64,
                        skill: ((lowest / SKILL_STEP).floor() * SKILL_STEP).max(1.0),
                        acceptances,
                        contributors: quest.contributors.len(),
                        expected_without,
                        levels,
                    },
                ))
            })
            .collect()
    }

    /// (quests, approximate bytes) held.
    pub fn memory(&self) -> (usize, usize) {
        let mut bytes = 0;
        for quest in self.quests.values() {
            bytes += MAP_ENTRY_OVERHEAD + std::mem::size_of::<(i64, QuestProfessions)>();
            bytes += quest.contributors.capacity() * (std::mem::size_of::<ContributorId>() + 1);
            bytes += quest.levels.capacity() * (std::mem::size_of::<(i64, usize)>() + 1);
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

    const POISONS: f64 = 40.0;

    fn accepted(quest_id: i64, level: f64, professions: &[(f64, f64)]) -> Vec<Observation<ProfessionsValue>> {
        let skills = professions.iter().map(|&(line, skill)| (Num(line), Num(skill))).collect();
        vec![Observation::new(
            quest_id,
            ProfessionsValue { level: Num(level), skills },
            Confidence::High,
            1.0,
        )]
    }

    /// `count` level 30 contributors accepting `quest_id` with `professions`, numbered from `first`.
    fn add(tally: &mut ProfessionTally, quest_id: i64, professions: &[(f64, f64)], count: u32, first: u32) {
        add_at(tally, 30.0, quest_id, professions, count, first);
    }

    fn add_at(tally: &mut ProfessionTally, level: f64, quest_id: i64, professions: &[(f64, f64)], count: u32, first: u32) {
        for contributor in first..first + count {
            tally.add(accepted(quest_id, level, professions), ContributorId(contributor));
        }
    }

    /// Characters accepting quest 1, half of them cooks, none with another profession.
    fn with_others() -> ProfessionTally {
        let mut tally = ProfessionTally::default();
        add(&mut tally, 1, &[(COOKING, 50.0)], 450, 0);
        add(&mut tally, 1, &[], 450, 450);
        tally
    }

    /// The (skill line, skill) of each quest that needs a profession.
    fn required(tally: &ProfessionTally) -> IndexMap<i64, (f64, f64)> {
        tally
            .required_skills()
            .into_iter()
            .map(|(id, required)| (id, (required.skill_line, required.skill)))
            .collect()
    }

    #[test]
    fn requires_the_profession_every_character_that_accepted_the_quest_had_at_the_lowest_skill_seen() {
        // 90854 Leather for Inclement Weather: the lowest leatherworking seen was 226.
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0), (COOKING, 1.0)], 30, 1000);
        add(&mut tally, 90854, &[(LEATHERWORKING, 300.0), (HERBALISM, 1.0)], 10, 2000);
        assert_eq!(required(&tally), IndexMap::from([(90854, (LEATHERWORKING, 225.0))]));
    }

    #[test]
    fn requires_no_profession_when_one_character_that_accepted_the_quest_lacked_it() {
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0)], 30, 1000);
        add(&mut tally, 90854, &[], 1, 2000);
        assert_eq!(required(&tally), IndexMap::new());
    }

    #[test]
    fn requires_no_profession_before_characters_without_it_were_expected_among_those_that_accepted_the_quest() {
        let mut tally = with_others();
        add(&mut tally, 90854, &[(LEATHERWORKING, 226.0)], 10, 1000);
        assert_eq!(required(&tally), IndexMap::new());
        // Cooking is common: 15 cooks are no sign that the quest needs it.
        add(&mut tally, 2, &[(COOKING, 75.0)], 15, 3000);
        assert!(!required(&tally).contains_key(&2));
    }

    #[test]
    fn judges_a_profession_against_the_characters_of_the_same_level() {
        // Few low-level characters cook, but nearly every level 60 one does.
        let mut tally = with_others();
        add_at(&mut tally, 60.0, 1, &[(COOKING, 300.0)], 300, 5000);
        add_at(&mut tally, 60.0, 1, &[], 5, 6000);
        add_at(&mut tally, 60.0, 3, &[(COOKING, 300.0)], 100, 7000);
        assert!(!required(&tally).contains_key(&3));
    }

    #[test]
    fn requires_no_skill_that_is_no_profession() {
        let mut tally = with_others();
        add(&mut tally, 96785, &[(POISONS, 20.0)], 40, 1000);
        assert_eq!(required(&tally), IndexMap::new());
    }

    #[test]
    fn requires_the_profession_fewest_others_have_when_several_qualify() {
        let mut tally = with_others();
        add(&mut tally, 2, &[(COOKING, 75.0), (LEATHERWORKING, 120.0)], 40, 1000);
        assert_eq!(required(&tally), IndexMap::from([(2, (LEATHERWORKING, 120.0))]));
    }

    #[test]
    fn requires_a_skill_of_at_least_1() {
        let mut tally = with_others();
        add(&mut tally, 2, &[(HERBALISM, 3.0)], 20, 1000);
        assert_eq!(required(&tally), IndexMap::from([(2, (HERBALISM, 1.0))]));
    }
}
