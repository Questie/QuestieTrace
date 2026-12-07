//! The merge of `QuestXP.db[questId] = {questLevel, xp}`. Port of `extract/merge/quest/questXp.ts`.
//!
//! The client reports the XP scaled to the player's level, the database stores the base value.
//! The two are equal while the quest is at most XP_FULL_RANGE levels below the player, so only
//! those samples are merged; each is compared with the quest level (a finalized fact). The client
//! also rounds the XP it shows, so a sample is matched with the Forever QuestXP table and the
//! table's raw value is exported.

use crate::merge::resources::{quest_xp_difficulty, quest_xp_for};
use crate::observation::Observation;
use crate::observers::quest::quest_xp::QuestXpValue;
use indexmap::IndexMap;

/// A quest more than this many levels below the player is scaled down.
const XP_FULL_RANGE: f64 = 5.0;

/// The raw XP of the difficulty most samples agree on. Only samples that are not scaled down and
/// match the rounded XP of one difficulty of `quest_level` in the Forever QuestXP table count;
/// buffed or mis-attributed samples match nothing. None without a quest level in the table, or
/// when the most observed difficulties tie.
pub fn merge(observations: &[Observation<QuestXpValue>], quest_level: Option<f64>) -> Option<f64> {
    let quest_level = quest_level?;

    let mut counts: IndexMap<usize, usize> = IndexMap::new();
    for observation in observations {
        if quest_level - observation.value.player_level < -XP_FULL_RANGE {
            continue;
        }
        if let Some(difficulty) = quest_xp_difficulty(quest_level, observation.value.xp) {
            *counts.entry(difficulty).or_default() += 1;
        }
    }

    let mut best = None;
    let mut best_count = 0;
    let mut tied = false;
    for (&difficulty, &count) in &counts {
        if count > best_count {
            best = Some(difficulty);
            best_count = count;
            tied = false;
        } else if count == best_count {
            tied = true;
        }
    }
    if tied {
        return None;
    }
    quest_xp_for(quest_level, best?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    fn observation(xp: f64, player_level: f64) -> Observation<QuestXpValue> {
        Observation::new(1, QuestXpValue { xp, player_level }, Confidence::High, 0.0)
    }

    #[test]
    fn merge_exports_the_raw_table_xp_for_a_sample_the_client_rounded() {
        assert_eq!(merge(&[observation(900.0, 12.0)], Some(12.0)), Some(910.0));
        assert_eq!(merge(&[observation(525.0, 8.0)], Some(8.0)), Some(530.0));
    }

    #[test]
    fn merge_ignores_samples_that_match_no_difficulty_of_the_quest_level() {
        assert_eq!(merge(&[observation(1000.0, 12.0), observation(900.0, 12.0)], Some(12.0)), Some(910.0));
        assert_eq!(merge(&[observation(1000.0, 12.0)], Some(12.0)), None);
    }

    #[test]
    fn merge_ignores_samples_of_a_quest_more_than_five_levels_below_the_player() {
        assert_eq!(merge(&[observation(900.0, 17.0)], Some(12.0)), Some(910.0));
        assert_eq!(merge(&[observation(900.0, 18.0)], Some(12.0)), None);
    }

    #[test]
    fn merge_returns_the_difficulty_most_samples_agree_on() {
        assert_eq!(
            merge(&[observation(900.0, 12.0), observation(230.0, 12.0), observation(900.0, 12.0)], Some(12.0)),
            Some(910.0)
        );
    }

    #[test]
    fn merge_returns_nothing_when_the_most_observed_difficulties_tie() {
        assert_eq!(merge(&[observation(900.0, 12.0), observation(230.0, 12.0)], Some(12.0)), None);
    }

    #[test]
    fn merge_returns_nothing_without_a_quest_level_or_a_table_row_for_it() {
        assert_eq!(merge(&[observation(900.0, 12.0)], None), None);
        assert_eq!(merge(&[observation(900.0, 12.0)], Some(-1.0)), None);
    }
}
