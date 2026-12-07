//! The merge of npcKeys.minLevel and npcKeys.maxLevel. Port of `extract/merge/npc/level.ts`.
//!
//! Min and max react to a single wrong level, so a level only counts when at least
//! MIN_SESSIONS sessions saw it and it was seen in at least MIN_SHARE of the sessions of the
//! NPC's most common level. That drops rare wrong pairings (e.g. 22 next to 200 sessions of
//! 23-24) but keeps real ranges of spawns with mixed levels.

use crate::aggregate::Num;
use crate::js;
use crate::observation::{Observation, SessionId};
use indexmap::{IndexMap, IndexSet};

/// Written out as the separate minLevel and maxLevel fields.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct NpcLevelRange {
    pub min: f64,
    pub max: f64,
}

const MIN_SESSIONS: usize = 2;

const MIN_SHARE: f64 = 0.1;

/// None when no level was seen often enough.
pub fn merge(observations: &[Observation<f64>]) -> Option<NpcLevelRange> {
    let mut sessions_by_level: IndexMap<Num, IndexSet<SessionId>> = IndexMap::new();
    for obs in observations {
        // A JS Map stores a -0 key as +0.
        sessions_by_level.entry(Num(obs.value + 0.0)).or_default().insert(obs.session);
    }
    let top = sessions_by_level.values().map(IndexSet::len).max().unwrap_or(0);
    let levels: Vec<f64> = sessions_by_level
        .iter()
        .filter(|(_, sessions)| sessions.len() >= MIN_SESSIONS && sessions.len() as f64 >= top as f64 * MIN_SHARE)
        .map(|(level, _)| level.0)
        .collect();
    if levels.is_empty() {
        return None;
    }
    Some(NpcLevelRange {
        min: js::min(&levels),
        max: js::max(&levels),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    fn sighting(session: u32, level: f64) -> Observation<f64> {
        Observation {
            session: SessionId(session),
            ..Observation::new(1, level, Confidence::High, 0.0)
        }
    }

    #[test]
    fn merge_returns_the_lowest_and_highest_level() {
        let range = merge(&[sighting(1, 12.0), sighting(2, 12.0), sighting(3, 13.0), sighting(4, 13.0)]);
        assert_eq!(range, Some(NpcLevelRange { min: 12.0, max: 13.0 }));
    }

    #[test]
    fn merge_ignores_levels_seen_in_only_one_session() {
        assert_eq!(
            merge(&[sighting(1, 12.0), sighting(2, 12.0), sighting(3, 20.0)]),
            Some(NpcLevelRange { min: 12.0, max: 12.0 })
        );
    }

    #[test]
    fn merge_ignores_levels_seen_far_less_often_than_the_most_common_level() {
        let mut observations: Vec<Observation<f64>> = (0..30).map(|session| sighting(session, 23.0)).collect();
        observations.extend([sighting(100, 22.0), sighting(101, 22.0)]);
        assert_eq!(merge(&observations), Some(NpcLevelRange { min: 23.0, max: 23.0 }));
    }

    #[test]
    fn merge_counts_one_session_once_per_level() {
        assert_eq!(merge(&[sighting(1, 12.0), sighting(1, 12.0)]), None);
    }
}
