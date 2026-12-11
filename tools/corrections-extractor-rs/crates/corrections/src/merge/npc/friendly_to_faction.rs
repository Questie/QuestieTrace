//! The merge of npcKeys.friendlyToFaction. Port of `extract/merge/npc/friendlyToFaction.ts`.
//!
//! The merge only decides a faction when at least MIN_SESSIONS_PER_FACTION sessions agree and
//! none disagrees, and only exports a value when both factions are decided. The one exception is
//! a fix by Blizzard: when sessions ordered by server time switch from one reaction to the other
//! exactly once, the newer reaction wins if at least MIN_SESSIONS_PER_FACTION sessions saw it.
//! Any other disagreement (several switches, a switch between sessions with the same server time,
//! a session that saw both, a session without a server time) leaves the faction undecided.

use crate::observation::{Observation, SessionId};
use crate::observers::npc::friendly_to_faction::FactionReactionValue;
use crate::probes::Faction;
use indexmap::{IndexMap, IndexSet};
use std::cmp::Ordering;

const MIN_SESSIONS_PER_FACTION: usize = 2;

/// The faction's reaction agreed by the sessions, or None when undecided.
fn decide_faction(observations: &[Observation<FactionReactionValue>], faction: Faction) -> Option<bool> {
    struct SessionReactions {
        friendly: IndexSet<bool>,
        time: Option<f64>,
    }
    let mut sessions: IndexMap<SessionId, SessionReactions> = IndexMap::new();
    for obs in observations.iter().filter(|obs| obs.value.faction == faction) {
        let session = sessions.entry(obs.session).or_insert_with(|| SessionReactions {
            friendly: IndexSet::new(),
            time: obs.value.session_time,
        });
        session.friendly.insert(obs.value.friendly);
    }
    if sessions.values().any(|session| session.friendly.len() > 1) {
        return None;
    }

    let first = sessions.values().next().map(|session| session.friendly[0]);
    if sessions.values().all(|session| Some(session.friendly[0]) == first) {
        return first.filter(|_| sessions.len() >= MIN_SESSIONS_PER_FACTION);
    }

    struct Vote {
        friendly: bool,
        time: f64,
    }
    // Sessions disagree: only a single switch over server time can decide, so every session needs one.
    let mut votes: Vec<Vote> = sessions
        .values()
        .map(|session| {
            Some(Vote {
                friendly: session.friendly[0],
                time: session.time?,
            })
        })
        .collect::<Option<_>>()?;
    votes.sort_by(|a, b| by_server_time(a.time, b.time));
    let switches: Vec<usize> = (1..votes.len()).filter(|&i| votes[i].friendly != votes[i - 1].friendly).collect();
    if switches.len() != 1 || votes[switches[0]].time == votes[switches[0] - 1].time {
        return None;
    }
    let newest = votes[votes.len() - 1].friendly;
    let newest_count = votes.iter().filter(|vote| vote.friendly == newest).count();
    (newest_count >= MIN_SESSIONS_PER_FACTION).then_some(newest)
}

/// TS sorts by `a.time - b.time`. That order for numbers (-0 equal to 0); NaN, which server
/// times never are, goes last instead of breaking the total order Rust's sort requires.
fn by_server_time(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
}

/// "A", "H" or "AH"; None when the value is not reliable enough to export or the NPC is hostile
/// to both factions.
pub fn merge(observations: &[Observation<FactionReactionValue>]) -> Option<&'static str> {
    let alliance = decide_faction(observations, Faction::Alliance)?;
    let horde = decide_faction(observations, Faction::Horde)?;
    match (alliance, horde) {
        (true, true) => Some("AH"),
        (true, false) => Some("A"),
        (false, true) => Some("H"),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;
    use Faction::{Alliance, Horde};

    fn reaction(faction: Faction, friendly: bool, session_time: Option<f64>) -> FactionReactionValue {
        FactionReactionValue {
            faction,
            friendly,
            session_time,
        }
    }

    /// TS `vote(entityId, sessionKey, faction, friendly, sessionTime = sessionKey * 1000)`.
    fn vote(session: u32, faction: Faction, friendly: bool) -> Observation<FactionReactionValue> {
        vote_at(session, faction, friendly, Some(f64::from(session) * 1000.0))
    }

    fn vote_at(session: u32, faction: Faction, friendly: bool, session_time: Option<f64>) -> Observation<FactionReactionValue> {
        Observation {
            entity_id: 1,
            value: reaction(faction, friendly, session_time),
            confidence: Confidence::High,
            t: 0.0,
            session: SessionId(session),
        }
    }

    // describe("mergeFriendlyToFaction")

    #[test]
    fn merge_gives_ah_when_both_factions_are_friendly_in_at_least_two_sessions_each() {
        assert_eq!(
            merge(&[vote(1, Alliance, true), vote(2, Alliance, true), vote(3, Horde, true), vote(4, Horde, true)]),
            Some("AH")
        );
    }

    #[test]
    fn merge_gives_only_the_friendly_faction_when_the_other_is_hostile() {
        assert_eq!(
            merge(&[vote(1, Alliance, false), vote(2, Alliance, false), vote(3, Horde, true), vote(4, Horde, true)]),
            Some("H")
        );
    }

    #[test]
    fn merge_gives_nothing_when_the_npc_is_hostile_to_both_factions() {
        assert_eq!(
            merge(&[vote(1, Alliance, false), vote(2, Alliance, false), vote(3, Horde, false), vote(4, Horde, false)]),
            None
        );
    }

    #[test]
    fn merge_gives_nothing_when_only_one_faction_was_observed() {
        assert_eq!(merge(&[vote(1, Alliance, true), vote(2, Alliance, true)]), None);
    }

    #[test]
    fn merge_gives_nothing_when_a_faction_was_observed_in_only_one_session() {
        assert_eq!(
            merge(&[vote(1, Alliance, true), vote(1, Alliance, true), vote(3, Horde, true), vote(4, Horde, true)]),
            None
        );
    }

    #[test]
    fn merge_gives_nothing_when_sessions_disagree_for_a_faction() {
        let votes = [
            vote(1, Alliance, true),
            vote(2, Alliance, true),
            vote(5, Alliance, false),
            vote(3, Horde, true),
            vote(4, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_uses_the_newer_reaction_when_sessions_switch_once_over_time() {
        let votes = [
            vote(1, Alliance, false),
            vote(2, Alliance, true),
            vote(3, Alliance, true),
            vote(4, Horde, true),
            vote(5, Horde, true),
        ];
        assert_eq!(merge(&votes), Some("AH"));
    }

    #[test]
    fn merge_decides_without_server_times_when_all_sessions_agree() {
        let votes = [
            vote_at(1, Alliance, true, None),
            vote_at(2, Alliance, true, None),
            vote_at(3, Horde, true, None),
            vote_at(4, Horde, true, None),
        ];
        assert_eq!(merge(&votes), Some("AH"));
    }

    #[test]
    fn merge_gives_nothing_when_the_switch_happens_between_sessions_with_the_same_server_time() {
        let votes = [
            vote_at(1, Alliance, false, Some(1000.0)),
            vote_at(2, Alliance, true, Some(1000.0)),
            vote_at(3, Alliance, true, Some(2000.0)),
            vote(4, Horde, true),
            vote(5, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_orders_sessions_by_server_time_rather_than_by_session() {
        let votes = [
            vote_at(1, Horde, true, Some(4000.0)),
            vote_at(2, Horde, true, Some(3000.0)),
            vote_at(3, Horde, false, Some(2000.0)),
            vote_at(4, Horde, false, Some(1000.0)),
            vote(5, Alliance, true),
            vote(6, Alliance, true),
        ];
        assert_eq!(merge(&votes), Some("AH"));
    }

    #[test]
    fn merge_gives_nothing_when_the_newer_reaction_was_seen_in_only_one_session() {
        let votes = [
            vote(1, Alliance, false),
            vote(2, Alliance, false),
            vote(3, Alliance, true),
            vote(4, Horde, true),
            vote(5, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_gives_nothing_when_sessions_switch_more_than_once_over_time() {
        let votes = [
            vote(1, Alliance, true),
            vote(2, Alliance, false),
            vote(3, Alliance, true),
            vote(4, Alliance, true),
            vote(5, Horde, true),
            vote(6, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_gives_nothing_when_disagreeing_sessions_have_no_server_time() {
        let votes = [
            vote_at(1, Alliance, false, None),
            vote(2, Alliance, true),
            vote(3, Alliance, true),
            vote(4, Horde, true),
            vote(5, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_gives_nothing_when_one_session_saw_both_reactions() {
        let votes = [
            vote(1, Alliance, false),
            vote(2, Alliance, true),
            vote(2, Alliance, false),
            vote(3, Alliance, true),
            vote(4, Alliance, true),
            vote(5, Horde, true),
            vote(6, Horde, true),
        ];
        assert_eq!(merge(&votes), None);
    }
}
