//! Quests whose value differs by the player's faction, e.g. the Craftsman's Writs rewarding 2566 for
//! Alliance and 2587 for Horde. One static value cannot hold both, so such a field is merged once
//! per faction and exported as a Dynamic Correction (see `lua.rs` `write_dynamic_corrections`).
//! Port of `extract/merge/quest/factionSplit.ts`, and of `giversByFaction` in `extract/index.ts`.

use crate::observation::{Observation, SessionId};
use crate::probes::Faction;

/// The value each player faction's observations merged to; None where a faction decided nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct FactionValues<R> {
    pub alliance: Option<R>,
    pub horde: Option<R>,
}

/// factionSplit.ts `mergeByFaction`: merges the observations of each player faction on their own;
/// those without a known faction are left out.
pub fn merge_by_faction<T: Clone, R>(
    observations: &[Observation<T>],
    faction_of: impl Fn(&Observation<T>) -> Option<Faction>,
    merge: impl Fn(&[Observation<T>]) -> Option<R>,
) -> FactionValues<R> {
    let of_faction = |faction: Faction| -> Vec<Observation<T>> { observations.iter().filter(|obs| faction_of(obs) == Some(faction)).cloned().collect() };
    FactionValues {
        alliance: merge(&of_faction(Faction::Alliance)),
        horde: merge(&of_faction(Faction::Horde)),
    }
}

/// factionSplit.ts `isFactionSplit`: whether both factions decided on a value and the values differ
/// (`print_alike` is `JSON.stringify(a) === JSON.stringify(b)`), so each needs its own correction.
pub fn is_faction_split<R>(values: &FactionValues<R>, print_alike: impl Fn(&R, &R) -> bool) -> bool {
    match (&values.alliance, &values.horde) {
        (Some(alliance), Some(horde)) => !print_alike(alliance, horde),
        _ => false,
    }
}

/// The faction each session saw one quest as, from its questFactions observations of the quest
/// (`factionBySession` of `giversByFaction`). Two sorted lists keep it small: on the whole archive
/// a quest is seen by many sessions.
#[derive(Debug, Default)]
pub struct SessionFactions {
    alliance: Vec<SessionId>,
    horde: Vec<SessionId>,
}

impl SessionFactions {
    pub fn new(observations: &[Observation<Faction>]) -> SessionFactions {
        let mut factions = SessionFactions::default();
        for obs in observations {
            match obs.value {
                Faction::Alliance => factions.alliance.push(obs.session),
                Faction::Horde => factions.horde.push(obs.session),
            }
        }
        for sessions in [&mut factions.alliance, &mut factions.horde] {
            sessions.sort_unstable();
            sessions.dedup();
            sessions.shrink_to_fit();
        }
        factions
    }

    /// The faction `session` saw the quest as; None when it did not see it, or saw it as both
    /// factions (a faction change), which leaves the session out.
    pub fn faction_of(&self, session: SessionId) -> Option<Faction> {
        match (self.alliance.binary_search(&session).is_ok(), self.horde.binary_search(&session).is_ok()) {
            (true, false) => Some(Faction::Alliance),
            (false, true) => Some(Faction::Horde),
            _ => None,
        }
    }
}

/// index.ts `giversByFaction`: a quest's starters or finishers merged once per player faction, the
/// faction of a session being the one it saw the quest as.
pub fn givers_by_faction<T: Clone, R>(
    observations: &[Observation<T>],
    factions: Option<&SessionFactions>,
    merge: impl Fn(&[Observation<T>]) -> Option<R>,
) -> FactionValues<R> {
    merge_by_faction(observations, |obs| factions.and_then(|factions| factions.faction_of(obs.session)), merge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;

    fn observation<T>(value: T, session: u32) -> Observation<T> {
        Observation {
            session: SessionId(session),
            ..Observation::new(1, value, Confidence::High, 0.0)
        }
    }

    fn sum(observations: &[Observation<f64>]) -> Option<f64> {
        (!observations.is_empty()).then(|| observations.iter().map(|obs| obs.value).sum())
    }

    #[test]
    fn merges_the_observations_of_each_player_faction_on_their_own_leaving_out_those_without_a_faction() {
        let factions = |session: u32| match session {
            1 | 2 => Some(Faction::Alliance),
            3 => Some(Faction::Horde),
            _ => None,
        };
        let observations = [observation(1.0, 1), observation(2.0, 2), observation(10.0, 3), observation(100.0, 4)];

        let merged = merge_by_faction(&observations, |obs| factions(obs.session.0), sum);

        assert_eq!(
            merged,
            FactionValues {
                alliance: Some(3.0),
                horde: Some(10.0)
            }
        );
    }

    #[test]
    fn is_a_split_only_when_both_factions_decided_on_different_values() {
        let split = |alliance: Option<f64>, horde: Option<f64>| is_faction_split(&FactionValues { alliance, horde }, |a, b| a == b);
        assert!(split(Some(2566.0), Some(2587.0)));
        assert!(!split(Some(2566.0), Some(2566.0)), "the factions agree");
        assert!(!split(Some(2566.0), None), "one faction decided nothing");
    }

    #[test]
    fn a_session_takes_the_faction_it_saw_the_quest_as_and_none_after_a_faction_change() {
        let factions = SessionFactions::new(&[
            observation(Faction::Horde, 7),
            observation(Faction::Alliance, 3),
            // Session 5 changed faction while the quest was known.
            observation(Faction::Alliance, 5),
            observation(Faction::Horde, 5),
            observation(Faction::Alliance, 3),
        ]);

        let seen: Vec<Option<Faction>> = [3, 5, 7, 9].into_iter().map(|session| factions.faction_of(SessionId(session))).collect();

        assert_eq!(seen, [Some(Faction::Alliance), None, Some(Faction::Horde), None]);
    }

    #[test]
    fn leaves_out_givers_of_sessions_with_no_faction_for_the_quest() {
        let factions = SessionFactions::new(&[observation(Faction::Alliance, 1), observation(Faction::Horde, 2)]);
        let givers = [observation(1.0, 1), observation(10.0, 2), observation(100.0, 3)];

        assert_eq!(
            givers_by_faction(&givers, Some(&factions), sum),
            FactionValues {
                alliance: Some(1.0),
                horde: Some(10.0)
            }
        );
        assert_eq!(givers_by_faction(&givers, None, sum), FactionValues { alliance: None, horde: None });
    }
}
