//! The merge of questKeys.reputationReward. Port of `extract/merge/quest/reputationReward.ts`.
//!
//! Gains are changed by things the trace cannot see in full, so the merge is strict. What one
//! turn-in records, and which are skipped, is with the observer
//! (`corrections_observe::observers::quest::reputation_reward`).
//! - Spillover (25% of another faction's gain, printed rounded either way) is not merged by
//!   amount. A spillover faction is kept when it passes the presence and session checks below
//!   and spills over from the same decided reward in at least MIN_AMOUNT_SHARE of its turn-ins;
//!   its amount is that reward / 4, unrounded.
//! - A faction is kept when it shows up in at least half of the quest's turn-ins with
//!   reputation and one amount, seen in at least MIN_SESSIONS sessions, covers at least
//!   MIN_AMOUNT_SHARE of the sessions not counted as bonuses (each session once), and no other
//!   such amount is seen in MIN_SESSIONS sessions and more than the rest of them. Amounts of the
//!   same sign and up to MAX_BONUS_FACTOR times its size are rested/event bonuses, so a gain or
//!   loss of that size is never counted against it. Lower amounts (e.g. cut off at a reputation
//!   cap) still count against it.
//! - A faction recorded as capped (at the bottom of hated or the top of exalted) has no change
//!   to merge, and its turn-ins do not count against its presence.
//! - A quest is dropped when both Alliance and Horde turned it in and their results differ,
//!   including when one side has too little data to decide. When both sides decided,
//!   [`merge_by_faction`] gives their rewards for the Dynamic Corrections (see faction_split.rs).

use crate::aggregate::Num;
use crate::js;
use crate::merge::quest::faction_split::FactionValues;
use crate::observation::{Observation, SessionId};
use crate::observers::quest::reputation_reward::{FactionRecord, ReputationTurnInValue, SPILLOVER_RATIO};
use crate::probes::Faction;
use indexmap::{IndexMap, IndexSet};
use std::collections::{HashMap, HashSet};

/// The merged reward: (factionID, amount) pairs sorted by faction. JS shape
/// `[[factionID, amount], ...]`.
pub type QuestReputationRewardValue = Vec<(f64, f64)>;

impl crate::memory::HeapSize for FactionRecord {
    fn heap_size(&self) -> usize {
        self.capacity() * std::mem::size_of::<(f64, f64)>()
    }
}

const MIN_SESSIONS: usize = 2;

const MIN_AMOUNT_SHARE: f64 = 0.8;

const MIN_PRESENCE_SHARE: f64 = 0.5;

const MAX_BONUS_FACTOR: f64 = 1.1;

/// Whether an amount is the base amount raised by a bonus, which never lowers a gain or a loss.
fn is_bonus(amount: f64, base: f64) -> bool {
    if js::sign(amount) != js::sign(base) {
        return false;
    }
    amount.abs() > base.abs() && amount.abs() <= base.abs() * MAX_BONUS_FACTOR
}

/// The first entry with the largest `size`, as a stable descending sort puts first.
fn first_largest<K, V>(entries: &IndexMap<K, V>, size: impl Fn(&V) -> usize) -> Option<(&K, &V)> {
    let mut best: Option<(&K, &V)> = None;
    for (key, value) in entries {
        if best.is_none_or(|(_, best)| size(value) > size(best)) {
            best = Some((key, value));
        }
    }
    best
}

fn merge_for_player_faction(observations: &[&Observation<ReputationTurnInValue>]) -> Option<QuestReputationRewardValue> {
    if observations.is_empty() {
        return None;
    }
    // Turn-ins that could show a faction's change: those where it was not at a reputation limit.
    let presence_needed = |faction_id: &Num| observations.iter().filter(|obs| !obs.value.capped.contains(&faction_id.0)).count() as f64 * MIN_PRESENCE_SHARE;

    // factionID -> amount -> sessions; JS Map keys turn -0 into 0.
    let mut sessions_by_faction: IndexMap<Num, IndexMap<Num, IndexSet<SessionId>>> = IndexMap::new();
    let mut turn_ins_by_faction: HashMap<Num, usize> = HashMap::new();
    for obs in observations {
        for (faction_id, amount) in obs.value.gains.iter() {
            *turn_ins_by_faction.entry(Num(faction_id)).or_default() += 1;
            sessions_by_faction
                .entry(Num(faction_id))
                .or_default()
                .entry(Num(amount + 0.0))
                .or_default()
                .insert(obs.session);
        }
    }

    let mut rewards: QuestReputationRewardValue = Vec::new();
    for (faction_id, amounts) in &sessions_by_faction {
        if (turn_ins_by_faction[faction_id] as f64) < presence_needed(faction_id) {
            continue;
        }
        let supported: IndexMap<Num, &IndexSet<SessionId>> = amounts
            .iter()
            .filter(|(_, sessions)| sessions.len() >= MIN_SESSIONS)
            .map(|(amount, sessions)| (*amount, sessions))
            .collect();
        let Some((&most_common, _)) = first_largest(&supported, |sessions| sessions.len()) else {
            continue;
        };
        // When bonuses were more common than the base, the most common amount is a bonus of a
        // smaller one: the first of the smallest, as a stable sort by size puts first.
        let mut base: Option<f64> = None;
        for amount in supported
            .keys()
            .map(|amount| amount.0)
            .filter(|&amount| amount == most_common.0 || is_bonus(most_common.0, amount))
        {
            if base.is_none_or(|base| amount.abs() < base.abs()) {
                base = Some(amount);
            }
        }
        let base = base.expect("the most common amount is its own candidate");
        let counted: Vec<(&Num, &IndexSet<SessionId>)> = amounts.iter().filter(|(amount, _)| !is_bonus(amount.0, base)).collect();
        let counted_sessions = counted.iter().flat_map(|(_, sessions)| sessions.iter()).collect::<HashSet<_>>().len();
        if (amounts.get(&Num(base)).map_or(0, IndexSet::len) as f64) < counted_sessions as f64 * MIN_AMOUNT_SHARE {
            continue;
        }
        // Another amount that is no bonus contradicts the base when seen in enough sessions of its
        // own (sessions can see both, when they turned the quest in more than once).
        let contradicted = counted.iter().any(|(amount, sessions)| {
            amount.0 != base && sessions.len() >= MIN_SESSIONS && ((counted_sessions - sessions.len()) as f64) < counted_sessions as f64 * MIN_AMOUNT_SHARE
        });
        if contradicted {
            continue;
        }
        rewards.push((faction_id.0, base));
    }

    let decided: HashMap<Num, f64> = rewards.iter().map(|&(faction_id, amount)| (Num(faction_id), amount)).collect();
    // factionID -> source factionID -> turn-ins.
    let mut spillover_sources: IndexMap<Num, IndexMap<Num, usize>> = IndexMap::new();
    let mut spillover_sessions: HashMap<Num, HashSet<SessionId>> = HashMap::new();
    for obs in observations {
        for (faction_id, source) in obs.value.spillover.iter() {
            *spillover_sources.entry(Num(faction_id)).or_default().entry(Num(source + 0.0)).or_default() += 1;
            spillover_sessions.entry(Num(faction_id)).or_default().insert(obs.session);
        }
    }
    for (faction_id, sources) in &spillover_sources {
        if decided.contains_key(faction_id) {
            continue;
        }
        let turn_ins: usize = sources.values().sum();
        if (turn_ins as f64) < presence_needed(faction_id) {
            continue;
        }
        if spillover_sessions.get(faction_id).map_or(0, HashSet::len) < MIN_SESSIONS {
            continue;
        }
        let Some((source, &count)) = first_largest(sources, |&count| count) else {
            continue;
        };
        let Some(source_amount) = decided.get(source) else { continue };
        if (count as f64) < turn_ins as f64 * MIN_AMOUNT_SHARE {
            continue;
        }
        rewards.push((faction_id.0, source_amount / SPILLOVER_RATIO));
    }

    if rewards.is_empty() {
        return None;
    }
    // Gains come before losses, each sorted by faction id (integers: total_cmp orders them like
    // `a[0] - b[0]`).
    rewards.sort_by(|a, b| (b.1 > 0.0).cmp(&(a.1 > 0.0)).then_with(|| a.0.total_cmp(&b.0)));
    Some(rewards)
}

/// `JSON.stringify(a) === JSON.stringify(b)` for merged rewards: undefined alike, numbers alike
/// when they print alike (±0 as 0, NaN and ±Infinity as null).
fn json_equal(a: &Option<QuestReputationRewardValue>, b: &Option<QuestReputationRewardValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => print_alike(a, b),
        _ => false,
    }
}

/// `JSON.stringify(a) === JSON.stringify(b)` for two rewards (see [`json_equal`]).
pub fn print_alike(a: &QuestReputationRewardValue, b: &QuestReputationRewardValue) -> bool {
    let number_equal = |x: f64, y: f64| {
        if x.is_finite() && y.is_finite() {
            x == y
        } else {
            !x.is_finite() && !y.is_finite()
        }
    };
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| number_equal(x.0, y.0) && number_equal(x.1, y.1))
}

/// The quest's reputation reward; None when no reliable reward could be derived.
pub fn merge(observations: &[Observation<ReputationTurnInValue>]) -> Option<QuestReputationRewardValue> {
    let (alliance_observations, horde_observations) = (of_faction(observations, Faction::Alliance), of_faction(observations, Faction::Horde));
    let alliance = merge_for_player_faction(&alliance_observations);
    let horde = merge_for_player_faction(&horde_observations);
    if !alliance_observations.is_empty() && !horde_observations.is_empty() && !json_equal(&alliance, &horde) {
        return None;
    }
    alliance.or(horde)
}

/// TS `mergeReputationRewardByFaction`: the reward of each player faction on its own, for quests
/// that reward different factions per side.
pub fn merge_by_faction(observations: &[Observation<ReputationTurnInValue>]) -> FactionValues<QuestReputationRewardValue> {
    FactionValues {
        alliance: merge_for_player_faction(&of_faction(observations, Faction::Alliance)),
        horde: merge_for_player_faction(&of_faction(observations, Faction::Horde)),
    }
}

/// The turn-ins of characters of `faction`.
fn of_faction(observations: &[Observation<ReputationTurnInValue>], faction: Faction) -> Vec<&Observation<ReputationTurnInValue>> {
    observations.iter().filter(|obs| obs.value.player_faction == faction).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    fn vote<const G: usize, const S: usize>(
        session: u32,
        faction: Faction,
        gains: [(f64, f64); G],
        spillover: [(f64, f64); S],
    ) -> Observation<ReputationTurnInValue> {
        let value = ReputationTurnInValue {
            player_faction: faction,
            gains: gains.into(),
            spillover: spillover.into(),
            capped: vec![],
        };
        Observation {
            entity_id: 1,
            value,
            confidence: Confidence::High,
            t: 0.0,
            session: SessionId(session),
        }
    }

    const H: Faction = Faction::Horde;
    const A: Faction = Faction::Alliance;

    #[test]
    fn merge_returns_the_reward_agreed_on_by_at_least_two_sessions() {
        assert_eq!(
            merge(&[vote(1, H, [(68.0, 100.0)], []), vote(2, H, [(68.0, 100.0)], [])]),
            Some(vec![(68.0, 100.0)])
        );
    }

    #[test]
    fn merge_returns_nothing_when_only_one_session_was_observed() {
        assert_eq!(merge(&[vote(1, H, [(68.0, 100.0)], []), vote(1, H, [(68.0, 100.0)], [])]), None);
    }

    #[test]
    fn merge_tolerates_a_minority_of_bonus_amounts() {
        let mut observations: Vec<_> = (1..=4).map(|session| vote(session, H, [(68.0, 100.0)], [])).collect();
        observations.push(vote(5, H, [(68.0, 110.0)], []));
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_returns_nothing_when_amounts_disagree_too_often() {
        assert_eq!(
            merge(&[vote(1, H, [(68.0, 100.0)], []), vote(2, H, [(68.0, 100.0)], []), vote(3, H, [(68.0, 50.0)], [])]),
            None
        );
    }

    #[test]
    fn merge_drops_a_faction_when_two_amounts_both_reach_the_session_thresholds() {
        let observations: Vec<_> = (1..=3)
            .flat_map(|session| [vote(session, H, [(68.0, 100.0)], []), vote(session, H, [(68.0, 150.0)], [])])
            .collect();
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_drops_a_faction_when_two_amounts_are_seen_equally_often() {
        let observations = [
            vote(1, H, [(68.0, 100.0)], []),
            vote(2, H, [(68.0, 100.0)], []),
            vote(3, H, [(68.0, 50.0)], []),
            vote(4, H, [(68.0, 50.0)], []),
        ];
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_ignores_bonus_amounts_up_to_10_percent_above_the_most_common_amount_however_many_there_are() {
        let mut observations: Vec<_> = (1..=3).map(|session| vote(session, A, [(2779.0, 50.0)], [])).collect();
        for (session, amount) in [(4, 55.0), (5, 55.0), (6, 51.0), (7, 54.0)] {
            observations.push(vote(session, A, [(2779.0, amount)], []));
        }
        assert_eq!(merge(&observations), Some(vec![(2779.0, 50.0)]));
    }

    #[test]
    fn merge_returns_the_base_amount_when_its_bonus_amount_is_seen_more_often() {
        let mut observations: Vec<_> = (1..=5).map(|session| vote(session, H, [(68.0, 110.0)], [])).collect();
        observations.extend([vote(6, H, [(68.0, 100.0)], []), vote(7, H, [(68.0, 100.0)], [])]);
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_counts_lower_amounts_against_the_base_amount_next_to_bonus_amounts() {
        let mut observations: Vec<_> = (1..=3).map(|session| vote(session, H, [(68.0, 50.0)], [])).collect();
        observations.extend((4..=7).map(|session| vote(session, H, [(68.0, 55.0)], [])));
        observations.push(vote(8, H, [(68.0, 40.0)], []));
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_counts_a_session_that_saw_the_base_amount_and_a_lower_one_once() {
        let mut observations: Vec<_> = [1, 2, 3].map(|session| vote(session, H, [(68.0, 100.0)], [])).to_vec();
        observations.push(vote(1, H, [(68.0, 50.0)], []));
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_keeps_the_base_amount_next_to_a_lower_one_seen_in_a_few_of_many_sessions() {
        let mut observations: Vec<_> = (0..50).map(|session| vote(session, H, [(68.0, 100.0)], [])).collect();
        observations.extend([vote(50, H, [(68.0, 50.0)], []), vote(51, H, [(68.0, 50.0)], [])]);
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_keeps_the_base_amount_next_to_a_lower_one_seen_in_exactly_a_fifth_of_the_sessions() {
        // Sessions 1 and 2 saw both amounts: 2 of 10 sessions saw 50, 10 of 10 saw 100.
        let mut observations: Vec<_> = (0..10).map(|session| vote(session, H, [(68.0, 100.0)], [])).collect();
        observations.extend([vote(1, H, [(68.0, 50.0)], []), vote(2, H, [(68.0, 50.0)], [])]);
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_drops_the_base_amount_next_to_a_lower_one_seen_in_more_than_a_fifth_of_the_sessions() {
        let mut observations: Vec<_> = (0..10).map(|session| vote(session, H, [(68.0, 100.0)], [])).collect();
        observations.extend([1, 2, 3].map(|session| vote(session, H, [(68.0, 50.0)], [])));
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_still_counts_a_session_that_only_saw_a_lower_amount_against_the_base_amount() {
        let mut observations: Vec<_> = [1, 2, 3].map(|session| vote(session, H, [(68.0, 100.0)], [])).to_vec();
        observations.extend([vote(1, H, [(68.0, 50.0)], []), vote(4, H, [(68.0, 50.0)], [])]);
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_ignores_bonus_amounts_of_a_reputation_loss() {
        let mut observations: Vec<_> = (1..=3).map(|session| vote(session, H, [(87.0, -100.0)], [])).collect();
        observations.extend([vote(4, H, [(87.0, -110.0)], []), vote(5, H, [(87.0, -105.0)], [])]);
        assert_eq!(merge(&observations), Some(vec![(87.0, -100.0)]));
    }

    #[test]
    fn merge_counts_amounts_more_than_10_percent_above_the_most_common_one_against_it() {
        let losses = [
            vote(1, H, [(87.0, -100.0)], []),
            vote(2, H, [(87.0, -100.0)], []),
            vote(3, H, [(87.0, -111.0)], []),
        ];
        assert_eq!(merge(&losses), None);
        let gains = [
            vote(1, H, [(68.0, 100.0)], []),
            vote(2, H, [(68.0, 100.0)], []),
            vote(3, H, [(68.0, 111.0)], []),
        ];
        assert_eq!(merge(&gains), None);
    }

    #[test]
    fn merge_keeps_a_reputation_gain_and_loss_of_the_same_quest_together() {
        let observations = [
            vote(1, H, [(92.0, -5000.0), (93.0, 1000.0)], []),
            vote(2, H, [(92.0, -5000.0), (93.0, 1000.0)], []),
            vote(3, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
            vote(4, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
        ];
        assert_eq!(merge(&observations), Some(vec![(93.0, 1000.0), (92.0, -5000.0)]));
    }

    #[test]
    fn merge_drops_a_faction_that_shows_up_in_less_than_half_of_the_turn_ins() {
        let observations = [
            vote(1, H, [(68.0, 100.0), (87.0, 5.0)], []),
            vote(2, H, [(68.0, 100.0), (87.0, 5.0)], []),
            vote(3, H, [(68.0, 100.0)], []),
            vote(4, H, [(68.0, 100.0)], []),
            vote(5, H, [(68.0, 100.0)], []),
        ];
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0)]));
    }

    #[test]
    fn merge_returns_nothing_when_alliance_and_horde_rewards_differ() {
        let observations = [
            vote(1, A, [(2778.0, 50.0)], []),
            vote(2, A, [(2778.0, 50.0)], []),
            vote(3, H, [(2779.0, 50.0)], []),
            vote(4, H, [(2779.0, 50.0)], []),
        ];
        assert_eq!(merge(&observations), None);
    }

    #[test]
    fn merge_returns_the_shared_reward_when_alliance_and_horde_agree() {
        let observations = [
            vote(1, A, [(59.0, 75.0)], []),
            vote(2, A, [(59.0, 75.0)], []),
            vote(3, H, [(59.0, 75.0)], []),
            vote(4, H, [(59.0, 75.0)], []),
        ];
        assert_eq!(merge(&observations), Some(vec![(59.0, 75.0)]));
    }

    #[test]
    fn merge_adds_spillover_as_an_unrounded_quarter_of_its_decided_source_reward() {
        let observations = [
            vote(1, A, [(69.0, 75.0)], [(47.0, 69.0), (54.0, 69.0)]),
            vote(2, A, [(69.0, 75.0)], [(47.0, 69.0), (54.0, 69.0)]),
            vote(3, A, [(69.0, 75.0)], [(47.0, 69.0)]),
        ];
        assert_eq!(merge(&observations), Some(vec![(47.0, 18.75), (54.0, 18.75), (69.0, 75.0)]));
    }

    #[test]
    fn merge_keeps_the_sign_of_negative_spillover() {
        let observations = [vote(1, H, [(87.0, -150.0)], [(21.0, 87.0)]), vote(2, H, [(87.0, -150.0)], [(21.0, 87.0)])];
        assert_eq!(merge(&observations), Some(vec![(21.0, -37.5), (87.0, -150.0)]));
    }

    #[test]
    fn merge_prefers_a_decided_base_reward_over_spillover_for_the_same_faction() {
        let observations = [
            vote(1, A, [(69.0, 100.0), (47.0, 25.0)], []),
            vote(2, A, [(69.0, 100.0), (47.0, 25.0)], []),
            vote(3, A, [(69.0, 100.0)], [(47.0, 69.0)]),
        ];
        assert_eq!(merge(&observations), Some(vec![(47.0, 25.0), (69.0, 100.0)]));
    }

    #[test]
    fn merge_drops_spillover_seen_in_only_one_session() {
        let observations = [vote(1, A, [(69.0, 100.0)], [(47.0, 69.0)]), vote(2, A, [(69.0, 100.0)], [])];
        assert_eq!(merge(&observations), Some(vec![(69.0, 100.0)]));
    }

    #[test]
    fn merge_drops_spillover_whose_source_reward_was_not_decided() {
        let observations = [vote(1, A, [(69.0, 100.0)], [(47.0, 69.0)]), vote(2, A, [(69.0, 50.0)], [(47.0, 69.0)])];
        assert_eq!(merge(&observations), None);
    }

    fn capped_vote<const G: usize, const S: usize>(
        session: u32,
        gains: [(f64, f64); G],
        spillover: [(f64, f64); S],
        capped: &[f64],
    ) -> Observation<ReputationTurnInValue> {
        let mut observation = vote(session, A, gains, spillover);
        observation.value.capped = capped.to_vec();
        observation
    }

    #[test]
    fn merge_does_not_count_turn_ins_with_a_capped_faction_against_its_presence() {
        let observations = [
            vote(1, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
            vote(2, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
            capped_vote(3, [(93.0, 1000.0)], [], &[92.0]),
            capped_vote(4, [(93.0, 1000.0)], [], &[92.0]),
            capped_vote(5, [(93.0, 1000.0)], [], &[92.0]),
        ];
        assert_eq!(merge(&observations), Some(vec![(93.0, 1000.0), (92.0, -5000.0)]));
        // Missing from most turn-ins without being capped: still dropped.
        let observations = [
            vote(1, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
            vote(2, A, [(92.0, -5000.0), (93.0, 1000.0)], []),
            capped_vote(3, [(93.0, 1000.0)], [], &[92.0]),
            vote(4, A, [(93.0, 1000.0)], []),
            vote(5, A, [(93.0, 1000.0)], []),
            vote(6, A, [(93.0, 1000.0)], []),
        ];
        assert_eq!(merge(&observations), Some(vec![(93.0, 1000.0)]));
    }

    #[test]
    fn merge_does_not_count_turn_ins_with_a_capped_faction_against_its_spillover_presence() {
        let observations = [
            vote(1, A, [(69.0, 100.0)], [(47.0, 69.0)]),
            vote(2, A, [(69.0, 100.0)], [(47.0, 69.0)]),
            capped_vote(3, [(69.0, 100.0)], [], &[47.0]),
            capped_vote(4, [(69.0, 100.0)], [], &[47.0]),
            capped_vote(5, [(69.0, 100.0)], [], &[47.0]),
        ];
        assert_eq!(merge(&observations), Some(vec![(47.0, 25.0), (69.0, 100.0)]));
    }

    #[test]
    fn merge_lists_gains_before_losses_each_sorted_by_faction_id() {
        let gains = [(92.0, -5000.0), (93.0, 1000.0), (94.0, 500.0), (95.0, -500.0)];
        assert_eq!(
            merge(&[vote(1, A, gains, []), vote(2, A, gains, [])]),
            Some(vec![(93.0, 1000.0), (94.0, 500.0), (92.0, -5000.0), (95.0, -500.0)])
        );
    }

    #[test]
    fn merge_sorts_rewards_by_faction_id() {
        let observations = [vote(1, H, [(87.0, -25.0), (68.0, 100.0)], []), vote(2, H, [(87.0, -25.0), (68.0, 100.0)], [])];
        assert_eq!(merge(&observations), Some(vec![(68.0, 100.0), (87.0, -25.0)]));
    }

    #[test]
    fn merges_the_turn_ins_of_each_player_faction_on_their_own() {
        let votes = [
            vote(1, Faction::Alliance, [(2566.0, 75.0)], []),
            vote(2, Faction::Alliance, [(2566.0, 75.0)], []),
            vote(3, Faction::Horde, [(2587.0, 75.0)], []),
            vote(4, Faction::Horde, [(2587.0, 75.0)], []),
        ];
        assert_eq!(
            merge_by_faction(&votes),
            FactionValues {
                alliance: Some(vec![(2566.0, 75.0)]),
                horde: Some(vec![(2587.0, 75.0)])
            }
        );
        // The static merge cannot hold both.
        assert_eq!(merge(&votes), None);
    }
}
