//! The merge of npcKeys.rank. Port of `extract/merge/npc/rank.ts`.
//!
//! The classification is static, so sessions can only disagree through a wrong pairing. The
//! rank seen in the most sessions wins; a tie or a rank seen in only one session gives no
//! value. Rank 0 is not exported, since it adds nothing over nil.

use crate::observation::{Observation, SessionId};
use indexmap::{IndexMap, IndexSet};
use std::cmp::Reverse;

const MIN_SESSIONS: usize = 2;

/// None when no rank is reliable enough to export, or the rank is 0.
pub fn merge(observations: &[Observation<i64>]) -> Option<i64> {
    let mut sessions_by_rank: IndexMap<i64, IndexSet<SessionId>> = IndexMap::new();
    for obs in observations {
        sessions_by_rank.entry(obs.value).or_default().insert(obs.session);
    }
    let mut counts: Vec<(i64, usize)> = sessions_by_rank.iter().map(|(&rank, sessions)| (rank, sessions.len())).collect();
    // Stable, like JS sort: equal counts keep their first-seen order.
    counts.sort_by_key(|&(_, count)| Reverse(count));
    let (best_rank, best_count) = *counts.first()?;
    let second_count = counts.get(1).map(|&(_, count)| count);
    if best_count < MIN_SESSIONS || Some(best_count) == second_count {
        return None;
    }
    (best_rank != 0).then_some(best_rank)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    fn vote(session: u32, rank: i64) -> Observation<i64> {
        Observation {
            session: SessionId(session),
            ..Observation::new(1, rank, Confidence::High, 0.0)
        }
    }

    #[test]
    fn merge_returns_the_rank_seen_in_the_most_sessions() {
        assert_eq!(merge(&[vote(1, 1), vote(2, 1), vote(3, 4)]), Some(1));
    }

    #[test]
    fn merge_counts_several_observations_in_one_session_once() {
        assert_eq!(merge(&[vote(1, 4), vote(1, 4), vote(1, 4), vote(2, 1), vote(3, 1)]), Some(1));
    }

    #[test]
    fn merge_gives_nothing_when_the_most_common_ranks_tie() {
        assert_eq!(merge(&[vote(1, 1), vote(2, 1), vote(3, 4), vote(4, 4)]), None);
    }

    #[test]
    fn merge_gives_nothing_for_a_rank_seen_in_only_one_session() {
        assert_eq!(merge(&[vote(1, 1), vote(1, 1)]), None);
    }

    #[test]
    fn merge_gives_nothing_for_rank_0() {
        assert_eq!(merge(&[vote(1, 0), vote(2, 0)]), None);
    }
}
