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
//! - Blizzard changes rewards (Craftsman's Writs went from 200 to 300 on Dec 9, 2026), and the
//!   amount most sessions saw is the old one for a long time after. When two amounts that are no
//!   bonus of each other are each seen in MIN_SESSIONS sessions, and the newer one's sessions begin
//!   after the others end, only the sessions after the last session of the others count (see
//!   [`change_cutoffs`]). Amounts cut off at a reputation cap do not count as an amount, and
//!   sessions without a server time are no longer counted once a change is found.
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
/// Amounts are whole numbers, so the largest bonus is rounded: 175 raised by 10% shows as 193.
fn is_bonus(amount: f64, base: f64) -> bool {
    if js::sign(amount) != js::sign(base) {
        return false;
    }
    amount.abs() > base.abs() && amount.abs() <= js::round(base.abs() * MAX_BONUS_FACTOR)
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

/// The sessions that saw an amount, with each one's server time.
type Seen = HashMap<SessionId, Option<f64>>;

/// A session's server time; None when it was not recorded.
pub type ServerTime<'t> = &'t dyn Fn(SessionId) -> Option<f64>;

/// The server time of a turn-in: its session's start, plus the seconds into the session it was made
/// at (a session can last hours and span a change). None when the session has no server time.
fn turn_in_time(obs: &Observation<ReputationTurnInValue>, server_time: ServerTime) -> Option<f64> {
    server_time(obs.session).map(|start| if obs.t.is_finite() { start + obs.t } else { start })
}

/// Per faction whose reward changed, the server time of the last session of the amounts before the
/// change. Of the amounts seen in at least MIN_SESSIONS sessions (turn-ins at a reputation limit
/// left out, as they may be cut off), those that are no bonus of another are the bases; a bonus
/// belongs to the largest base it is a bonus of. The base of the newest session is the current
/// one, and the newest session of any other ends the period before, when the two periods do not
/// overlap: at most 1 - MIN_AMOUNT_SHARE of the current base's sessions are of that period. A
/// reward that alternates with the player's state has no change. A faction with one base, with a
/// base without a server time, or with bases whose newest sessions are alike, has none.
fn change_cutoffs(observations: &[&Observation<ReputationTurnInValue>], server_time: ServerTime) -> HashMap<Num, f64> {
    // factionID -> amount -> its sessions.
    let mut seen: IndexMap<Num, IndexMap<Num, Seen>> = IndexMap::new();
    for obs in observations {
        for (faction_id, amount) in obs.value.gains.iter() {
            if !obs.value.capped.contains(&faction_id) {
                let time = turn_in_time(obs, server_time);
                let sessions = seen.entry(Num(faction_id)).or_default().entry(Num(amount + 0.0)).or_default();
                // The newest turn-in of the session.
                let newest = sessions.entry(obs.session).or_insert(time);
                *newest = match (*newest, time) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
        }
    }
    let mut cutoffs = HashMap::new();
    for (faction_id, amounts) in &seen {
        let supported: Vec<f64> = amounts
            .iter()
            .filter(|(_, sessions)| sessions.len() >= MIN_SESSIONS)
            .map(|(amount, _)| amount.0)
            .collect();
        let bases: Vec<f64> = supported
            .iter()
            .copied()
            .filter(|&amount| !supported.iter().any(|&other| is_bonus(amount, other)))
            .collect();
        if bases.len() < 2 {
            continue;
        }
        // Per base, the sessions of its amounts and its bonuses.
        let mut groups: Vec<Seen> = vec![Seen::new(); bases.len()];
        for (amount, sessions) in amounts {
            let owners = (0..bases.len()).filter(|&at| bases[at] == amount.0 || is_bonus(amount.0, bases[at]));
            if let Some(owner) = owners.max_by(|&a, &b| bases[a].total_cmp(&bases[b])) {
                for (&session, &time) in sessions {
                    // A session seen with several amounts of a group keeps its newest time.
                    let newest = groups[owner].entry(session).or_insert(time);
                    *newest = match (*newest, time) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                }
            }
        }
        let newest: Vec<Option<f64>> = groups.iter().map(|group| group.values().flatten().copied().reduce(f64::max)).collect();
        if newest.iter().any(Option::is_none) {
            continue;
        }
        let newest: Vec<f64> = newest.into_iter().flatten().collect();
        let current_time = newest.iter().copied().reduce(f64::max).expect("two bases");
        let current: Vec<usize> = (0..bases.len()).filter(|&at| newest[at] == current_time).collect();
        let [current] = current[..] else { continue };
        let Some(cutoff) = (0..bases.len()).filter(|&at| at != current).map(|at| newest[at]).reduce(f64::max) else {
            continue;
        };
        let timed: Vec<f64> = groups[current].values().flatten().copied().collect();
        let before = timed.iter().filter(|&&time| time <= cutoff).count();
        if before as f64 <= timed.len() as f64 * (1.0 - MIN_AMOUNT_SHARE) + 1e-9 {
            cutoffs.insert(*faction_id, cutoff);
        }
    }
    cutoffs
}

fn merge_for_player_faction(observations: &[&Observation<ReputationTurnInValue>], server_time: ServerTime) -> Option<QuestReputationRewardValue> {
    if observations.is_empty() {
        return None;
    }
    let cutoffs = change_cutoffs(observations, server_time);
    // Whether a turn-in is of the period a faction's reward is judged by: after its last change.
    let is_current = |obs: &Observation<ReputationTurnInValue>, faction_id: &Num| {
        cutoffs
            .get(faction_id)
            .is_none_or(|&cutoff| turn_in_time(obs, server_time).is_some_and(|time| time > cutoff))
    };
    // Turn-ins that could show a faction's change: those where it was not at a reputation limit.
    // A spillover's source narrows them to those of the source's current period too.
    let presence_needed = |faction_id: &Num, source: Option<&Num>| {
        let showing = observations
            .iter()
            .filter(|obs| !obs.value.capped.contains(&faction_id.0) && is_current(obs, faction_id) && source.is_none_or(|source| is_current(obs, source)));
        showing.count() as f64 * MIN_PRESENCE_SHARE
    };

    // factionID -> amount -> sessions; JS Map keys turn -0 into 0.
    let mut sessions_by_faction: IndexMap<Num, IndexMap<Num, IndexSet<SessionId>>> = IndexMap::new();
    let mut turn_ins_by_faction: HashMap<Num, usize> = HashMap::new();
    for obs in observations {
        for (faction_id, amount) in obs.value.gains.iter() {
            if !is_current(obs, &Num(faction_id)) {
                continue;
            }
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
        if (turn_ins_by_faction[faction_id] as f64) < presence_needed(faction_id, None) {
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
    for obs in observations {
        for (faction_id, source) in obs.value.spillover.iter() {
            // A spillover follows the reward it spills over from, so only turn-ins of the current
            // periods of both count.
            if !is_current(obs, &Num(faction_id)) || !is_current(obs, &Num(source)) {
                continue;
            }
            *spillover_sources.entry(Num(faction_id)).or_default().entry(Num(source + 0.0)).or_default() += 1;
        }
    }
    for (faction_id, sources) in &spillover_sources {
        if decided.contains_key(faction_id) {
            continue;
        }
        let Some((source, &count)) = first_largest(sources, |&count| count) else {
            continue;
        };
        let Some(source_amount) = decided.get(source) else { continue };
        // Judged by the selected source's period, like `presence_needed`: a spillover of another
        // source that is not of it is no turn-in of this one, nor a session that supports it.
        let (turn_ins, sessions) = observations
            .iter()
            .flat_map(|obs| obs.value.spillover.iter().map(move |(spilled, from)| (obs, Num(spilled), Num(from))))
            .filter(|(obs, spilled, from)| spilled == faction_id && is_current(obs, spilled) && is_current(obs, from) && is_current(obs, source))
            .fold((0usize, HashSet::new()), |(turn_ins, mut sessions), (obs, _, _)| {
                sessions.insert(obs.session);
                (turn_ins + 1, sessions)
            });
        if sessions.len() < MIN_SESSIONS {
            continue;
        }
        if (turn_ins as f64) < presence_needed(faction_id, Some(source)) {
            continue;
        }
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
pub fn merge(observations: &[Observation<ReputationTurnInValue>], server_time: ServerTime) -> Option<QuestReputationRewardValue> {
    let (alliance_observations, horde_observations) = (of_faction(observations, Faction::Alliance), of_faction(observations, Faction::Horde));
    let alliance = merge_for_player_faction(&alliance_observations, server_time);
    let horde = merge_for_player_faction(&horde_observations, server_time);
    if !alliance_observations.is_empty() && !horde_observations.is_empty() && !json_equal(&alliance, &horde) {
        return None;
    }
    alliance.or(horde)
}

/// TS `mergeReputationRewardByFaction`: the reward of each player faction on its own, for quests
/// that reward different factions per side.
pub fn merge_by_faction(observations: &[Observation<ReputationTurnInValue>], server_time: ServerTime) -> FactionValues<QuestReputationRewardValue> {
    FactionValues {
        alliance: merge_for_player_faction(&of_faction(observations, Faction::Alliance), server_time),
        horde: merge_for_player_faction(&of_faction(observations, Faction::Horde), server_time),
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

    /// The merges of sessions whose server time is not known.
    fn merge(observations: &[Observation<ReputationTurnInValue>]) -> Option<QuestReputationRewardValue> {
        super::merge(observations, &|_| None)
    }

    fn merge_by_faction(observations: &[Observation<ReputationTurnInValue>]) -> FactionValues<QuestReputationRewardValue> {
        super::merge_by_faction(observations, &|_| None)
    }

    /// Horde votes of sessions `first..first + count` at server time `first` (a session each second),
    /// each giving `amount` of faction 2587.
    fn writs(first: u32, count: u32, amount: f64) -> Vec<Observation<ReputationTurnInValue>> {
        (first..first + count).map(|session| vote(session, H, [(2587.0, amount)], [])).collect()
    }

    /// A session's server time is its number.
    fn numbered(session: SessionId) -> Option<f64> {
        Some(f64::from(session.0))
    }

    #[test]
    fn merge_takes_the_reward_of_the_newest_sessions_when_blizzard_raised_it() {
        // Craftsman's Writs went from 200 to 300 on Dec 9: the old amount has the most sessions.
        let votes: Vec<_> = writs(1, 20, 200.0).into_iter().chain(writs(100, 3, 300.0)).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 300.0)]));
        // Without server times, the old amount has 80% and wins.
        assert_eq!(merge(&votes), Some(vec![(2587.0, 200.0)]));
        // So does a quest with so few old sessions that it was dropped for the two amounts.
        let votes: Vec<_> = writs(1, 5, 200.0).into_iter().chain(writs(100, 3, 300.0)).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 300.0)]));
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_counts_a_bonus_rounded_up_to_a_whole_number_as_a_bonus() {
        // 175 with a 10% bonus is 192.5, which the client shows as 193; 75 gets 83.
        for (base, bonus) in [(175.0, 192.0), (175.0, 193.0), (75.0, 83.0)] {
            let votes: Vec<_> = writs(1, 3, base).into_iter().chain(writs(10, 2, bonus)).collect();
            assert_eq!(merge(&votes), Some(vec![(2587.0, base)]), "{base} {bonus}");
        }
        // 194 is no bonus of 175 any more.
        let votes: Vec<_> = writs(1, 3, 175.0).into_iter().chain(writs(10, 2, 194.0)).collect();
        assert_eq!(merge(&votes), None);
    }

    #[test]
    fn merge_orders_turn_ins_by_their_own_time_not_their_sessions_start() {
        // Session 11 started before the old sessions ended and turned in 100 seconds later, after the
        // change; with its start as its time, the amounts would overlap and no change be found.
        let long = |session: u32, amount: f64, t: f64| Observation {
            t,
            ..vote(session, H, [(2587.0, amount)], [])
        };
        let votes: Vec<_> = writs(1, 10, 200.0)
            .into_iter()
            .chain([long(11, 300.0, 100.0), long(12, 300.0, 0.0), long(13, 300.0, 0.0)])
            .collect();
        let time = |session: SessionId| Some(if session.0 == 11 { 5.0 } else { f64::from(session.0) * 10.0 });
        assert_eq!(super::merge(&votes, &time), Some(vec![(2587.0, 300.0)]));
    }

    #[test]
    fn merge_counts_only_the_spillover_of_the_period_after_a_change() {
        // Until the change the reward spilled over to faction 2588; after it, it did not.
        let old = (1..=10).map(|session| vote(session, H, [(2587.0, 200.0)], [(2588.0, 2587.0)]));
        let new = (100..104).map(|session| vote(session, H, [(2587.0, 300.0)], []));
        let votes: Vec<_> = old.chain(new).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 300.0)]));
        // Without a change, the spillover counts: it is a quarter of the reward.
        let votes: Vec<_> = (1..=10).map(|session| vote(session, H, [(2587.0, 200.0)], [(2588.0, 2587.0)])).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 200.0), (2588.0, 50.0)]));
    }

    #[test]
    fn merge_keeps_the_reward_when_a_single_newer_session_differs() {
        let votes: Vec<_> = writs(1, 5, 200.0).into_iter().chain(writs(100, 1, 300.0)).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 200.0)]));
    }

    #[test]
    fn merge_counts_a_bonus_of_the_new_amount_as_that_amount() {
        let votes: Vec<_> = writs(1, 10, 200.0)
            .into_iter()
            .chain(writs(100, 4, 300.0))
            .chain(writs(110, 2, 330.0))
            .collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 300.0)]));
    }

    #[test]
    fn merge_ignores_amounts_cut_off_at_a_reputation_cap_when_looking_for_a_change() {
        let capped = |session: u32| {
            let mut vote = vote(session, H, [(2587.0, 150.0)], []);
            vote.value.capped = vec![2587.0];
            vote
        };
        let votes: Vec<_> = writs(1, 15, 200.0).into_iter().chain([capped(100), capped(101), capped(102)]).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 200.0)]));
    }

    #[test]
    fn merge_finds_no_change_when_a_base_has_no_server_time() {
        let time = |session: SessionId| (session.0 >= 100).then_some(f64::from(session.0));
        let votes: Vec<_> = writs(1, 3, 300.0).into_iter().chain(writs(100, 2, 300.0)).chain(writs(50, 2, 200.0)).collect();
        // The 200s have no time: nothing says they are older, so the amounts contradict.
        assert_eq!(super::merge(&votes, &time), None);
    }

    #[test]
    fn merge_leaves_out_sessions_without_a_server_time_once_it_found_a_change() {
        let time = |session: SessionId| (session.0 != 7).then_some(f64::from(session.0));
        // Session 7 saw 200 and has no time: it may be as old as the other 200s, so it is no 300.
        let votes: Vec<_> = writs(1, 6, 200.0).into_iter().chain(writs(7, 1, 200.0)).chain(writs(100, 3, 300.0)).collect();
        assert_eq!(super::merge(&votes, &time), Some(vec![(2587.0, 300.0)]));
    }

    #[test]
    fn merge_finds_no_change_in_amounts_that_alternate_over_time() {
        // A reward of 100 or 150 by the player's state, not by the time: the newest sessions alone
        // must not decide.
        let votes: Vec<_> = (1..=22)
            .map(|session| vote(session, H, [(2587.0, if session % 2 == 0 || session > 20 { 150.0 } else { 100.0 })], []))
            .collect();
        assert_eq!(super::merge(&votes, &numbered), None);
    }

    #[test]
    fn merge_credits_a_bonus_to_the_largest_amount_it_is_a_bonus_of() {
        // 110 is a bonus of 100 and of 105; the sessions at 110 are the newest of the old amounts.
        let votes: Vec<_> = writs(1, 5, 100.0)
            .into_iter()
            .chain(writs(10, 5, 105.0))
            .chain(writs(20, 2, 110.0))
            .chain(writs(100, 4, 300.0))
            .collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 300.0)]));
    }

    #[test]
    fn merge_takes_a_bonus_seen_twice_as_the_new_amount_when_the_plain_amount_was_never_seen() {
        // A known limit: 330 is 300 with a 10% bonus, but 300 itself was not seen yet.
        let votes: Vec<_> = writs(1, 5, 200.0).into_iter().chain(writs(100, 2, 330.0)).collect();
        assert_eq!(super::merge(&votes, &numbered), Some(vec![(2587.0, 330.0)]));
    }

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

    #[test]
    fn merge_counts_only_spillover_turn_ins_of_the_selected_sources_period() {
        // The spillover of 70 was seen before the reward of 69 changed: it is no turn-in of the
        // current period that 69's spillover is judged by.
        let observations = [
            vote(1, A, [(69.0, 100.0)], [(47.0, 70.0)]),
            vote(2, A, [(69.0, 100.0)], [(47.0, 70.0)]),
            vote(3, A, [(69.0, 100.0)], []),
            vote(4, A, [(69.0, 100.0)], []),
            vote(5, A, [(69.0, 100.0)], []),
            vote(100, A, [(69.0, 200.0)], [(47.0, 69.0)]),
            vote(101, A, [(69.0, 200.0)], [(47.0, 69.0)]),
            vote(102, A, [(69.0, 200.0)], [(47.0, 69.0)]),
            vote(103, A, [(69.0, 200.0)], []),
            vote(104, A, [(69.0, 200.0)], []),
        ];
        let by_number = |session: SessionId| Some(f64::from(session.0));
        assert_eq!(super::merge(&observations, &by_number), Some(vec![(47.0, 50.0), (69.0, 200.0)]));
    }

    #[test]
    fn merge_needs_two_sessions_of_the_selected_sources_period_to_support_spillover() {
        // 47 spilled over from 70 in an older session and, twice, from 69 in a single current one:
        // two sessions in all, but one of 69's period, and a turn-in twice in a session is one.
        let observations = [
            vote(1, A, [(69.0, 100.0)], [(47.0, 70.0)]),
            vote(2, A, [(69.0, 100.0)], []),
            vote(100, A, [(69.0, 200.0)], [(47.0, 69.0)]),
            vote(100, A, [(69.0, 200.0)], [(47.0, 69.0)]),
            vote(101, A, [(69.0, 200.0)], []),
        ];
        let by_number = |session: SessionId| Some(f64::from(session.0));
        assert_eq!(super::merge(&observations, &by_number), Some(vec![(69.0, 200.0)]));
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
