//! The default merge: one value per entity of a scalar field. Ports `extract/aggregate.ts`.
//!
//! Default (scalar) policy: highest confidence wins; ties go to the most observed value, then to
//! the one of the newest session (server time), then to the most recent time within a session,
//! then to the value seen first. Fields whose merge is not "pick one winner" keep every
//! observation and merge them themselves.

use crate::aggregate::{Num, SessionGroup, SessionScalars};
use crate::js;
use crate::merge::sessions::Sessions;
use crate::observation::{Confidence, Observation, SessionId};
use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;
use std::cmp::Ordering;
use std::hash::Hash;

/// Everything the scalar merge needs about one value of one entity.
#[derive(Clone, Debug)]
pub struct ScalarGroup<T> {
    pub value: T,
    pub confidence: Confidence,
    pub count: usize,
    pub latest_t: f64,
    /// Distinct sessions with a server time that observed this value.
    pub timed_session_count: usize,
    /// The oldest day of server time of those sessions.
    first_day: Option<i32>,
    last_session: SessionId,
    /// Newest server time among those sessions; None when none had one.
    pub newest_session_time: Option<f64>,
    /// Latest t among the observations of the sessions at newest_session_time; None when that is.
    pub newest_session_t: Option<f64>,
}

/// Per entity, the distinct values observed, in the order they were first observed.
pub struct ScalarSummary<T: Eq + Hash> {
    entities: IndexMap<i64, IndexMap<T, ScalarGroup<T>, FxBuildHasher>, FxBuildHasher>,
    session_days: IndexMap<i64, EntitySessionDays, FxBuildHasher>,
}

/// The sessions with a server time that observed any value of one entity, each counted once, per
/// day of server time, oldest day first.
#[derive(Default)]
struct EntitySessionDays {
    days: Vec<(i32, u32)>,
    last_session: Option<SessionId>,
}

impl<T: Eq + Hash> Default for ScalarSummary<T> {
    fn default() -> Self {
        ScalarSummary {
            entities: IndexMap::default(),
            session_days: IndexMap::default(),
        }
    }
}

impl<T: Clone + Eq + Hash> ScalarSummary<T> {
    fn days_of(&self, entity: i64) -> &[(i32, u32)] {
        self.session_days.get(&entity).map_or(&[], |entity| &entity.days)
    }

    /// aggregate.ts `addToScalarSummary`. Observations of one session must be added together.
    pub fn add(&mut self, observations: impl IntoIterator<Item = Observation<T>>, sessions: &Sessions) {
        let mut run: Vec<Observation<T>> = Vec::new();
        for obs in observations {
            if run.last().is_some_and(|last| last.session != obs.session) {
                let session = run[0].session;
                self.add_session(SessionScalars::new(std::mem::take(&mut run)), session, sessions);
            }
            run.push(obs);
        }
        if let Some(first) = run.first() {
            let session = first.session;
            self.add_session(SessionScalars::new(run), session, sessions);
        }
    }

    /// Adds one session's observations, already merged per entity and value.
    pub fn add_session(&mut self, scalars: SessionScalars<T>, session: SessionId, sessions: &Sessions) {
        let session_time = sessions.server_time(session);
        for group in scalars.groups {
            self.add_group(group, session, session_time);
        }
    }

    /// Merges a session's group into the entity's group of the same value, exactly as adding its
    /// observations one by one would.
    fn add_group(&mut self, part: SessionGroup<T>, session: SessionId, session_time: Option<f64>) {
        if let Some(time) = session_time {
            // A session observing several values of the entity is one session of the entity.
            let entity = self.session_days.entry(part.entity_id).or_default();
            if entity.last_session != Some(session) {
                entity.last_session = Some(session);
                record_day(&mut entity.days, day_of(time));
            }
        }
        let groups = self.entities.entry(part.entity_id).or_default();
        match groups.get_mut(&part.value) {
            None => {
                // The first observation sets latest_t; later ones raise it (a NaN first t sticks).
                let latest_t = if part.max_t > part.first_t { part.max_t } else { part.first_t };
                groups.insert(
                    part.value.clone(),
                    ScalarGroup {
                        value: part.value,
                        confidence: part.confidence,
                        count: part.count,
                        latest_t,
                        timed_session_count: usize::from(session_time.is_some()),
                        first_day: session_time.map(day_of),
                        last_session: session,
                        newest_session_time: session_time,
                        newest_session_t: session_time.map(|_| part.latest_t),
                    },
                );
            }
            Some(group) => {
                group.count += part.count;
                group.confidence = group.confidence.max(part.confidence);
                if part.max_t > group.latest_t {
                    group.latest_t = part.max_t;
                }
                // A new session id means a new session: one session's groups come together.
                if session_time.is_some() && session != group.last_session {
                    group.timed_session_count += 1;
                }
                if let Some(time) = session_time {
                    group.first_day = Some(group.first_day.map_or(day_of(time), |first| first.min(day_of(time))));
                }
                group.last_session = session;
                if let Some(time) = session_time {
                    if group.newest_session_time.is_none_or(|newest| time > newest) {
                        group.newest_session_time = Some(time);
                        group.newest_session_t = Some(part.latest_t);
                    } else if group.newest_session_time == Some(time) {
                        let latest = group.newest_session_t.unwrap_or(f64::NEG_INFINITY);
                        group.newest_session_t = Some(js::max(&[latest, part.latest_t]));
                    }
                }
            }
        }
    }

    /// Drops the values `keep` rejects, and the entities left without a value.
    pub fn retain(&mut self, keep: impl Fn(&T) -> bool) {
        self.entities.retain(|_, groups| {
            groups.retain(|value, _| keep(value));
            !groups.is_empty()
        });
        let entities = &self.entities;
        self.session_days.retain(|id, _| entities.contains_key(id));
    }

    /// aggregate.ts `aggregateScalarSummary`: one fact per entity by the default policy.
    pub fn aggregate(&self) -> IndexMap<i64, T> {
        self.entities
            .iter()
            .map(|(&id, groups)| {
                let mut sorted: Vec<&ScalarGroup<T>> = groups.values().collect();
                sorted.sort_by(|a, b| default_order(a, b));
                (id, sorted[0].value.clone())
            })
            .collect()
    }

    /// aggregate.ts `aggregateNewestScalarSummary`, for values that change over time (a renamed
    /// NPC): among the values seen in at least two sessions with a server time, the one seen in
    /// the newest session wins, provided it has at least [`NEWEST_MIN_SHARE`] of the sessions of the
    /// best supported value or [`NEWEST_MIN_SHARE_SINCE_FIRST`] of the sessions since its first;
    /// without such a value, the default policy decides.
    pub fn aggregate_newest(&self) -> IndexMap<i64, T> {
        self.entities
            .iter()
            .map(|(&id, groups)| (id, newest_winner(groups.values().collect(), self.days_of(id), false).value.clone()))
            .collect()
    }

    /// Like [`Self::aggregate_newest`], but a value another value took over from does not win,
    /// though sessions that still report it are the newest: the taking value first appeared later
    /// and has [`NEWEST_MIN_SHARE_SINCE_FIRST`] of the sessions since. For a quest Blizzard moved to
    /// another zone, where some clients keep reporting the old one.
    pub fn aggregate_newest_taken_over(&self) -> IndexMap<i64, T> {
        self.entities
            .iter()
            .map(|(&id, groups)| (id, newest_winner(groups.values().collect(), self.days_of(id), true).value.clone()))
            .collect()
    }

    /// aggregate.ts `aggregateAgreedScalarSummary`, for values that rarely change but are sometimes
    /// observed wrongly (an NPC subname attached to a neighbouring NPC): the value seen in the most
    /// sessions wins, but only when at least [`AGREED_MIN_SESSIONS`] sessions saw it and it has
    /// [`AGREED_MIN_LEAD`] times the sessions of the runner-up. Entities without such a value are
    /// left out. Only sessions with a server time are counted.
    pub fn aggregate_agreed(&self) -> IndexMap<i64, T> {
        self.agreed(false)
    }

    /// Like [`Self::aggregate_agreed`], but a value nothing else was observed against wins even when
    /// it is seen in a single session: nothing contradicts it, and a rare entity would otherwise
    /// get no value.
    pub fn aggregate_agreed_or_uncontested(&self) -> IndexMap<i64, T> {
        self.agreed(true)
    }

    fn agreed(&self, accept_uncontested: bool) -> IndexMap<i64, T> {
        self.entities
            .iter()
            .filter_map(|(&id, groups)| {
                let mut sorted: Vec<&ScalarGroup<T>> = groups.values().collect();
                sorted.sort_by(|a, b| b.timed_session_count.cmp(&a.timed_session_count).then_with(|| default_order(a, b)));
                let winner = sorted[0];
                if accept_uncontested && sorted.len() == 1 {
                    return Some((id, winner.value.clone()));
                }
                let has_lead = sorted
                    .get(1)
                    .is_none_or(|runner_up| winner.timed_session_count >= AGREED_MIN_LEAD * runner_up.timed_session_count);
                (winner.timed_session_count >= AGREED_MIN_SESSIONS && has_lead).then(|| (id, winner.value.clone()))
            })
            .collect()
    }
}

impl ScalarSummary<String> {
    /// aggregate.ts `aggregateNewestNameScalarSummary`: like [`Self::aggregate_newest`], for names
    /// that exist in several variants at once (a creature spawning as male and as female is named
    /// "Nachtläufer" or "Nachtläuferin"): when the newest name has well supported near-identical
    /// variants (directly or through other such variants), the shortest of them wins (alphabetically on equal length), so the result does not
    /// change with whichever session is newest. A name without such variants, such as a rename, is
    /// decided as in [`Self::aggregate_newest`].
    pub fn aggregate_newest_name(&self) -> IndexMap<i64, String> {
        self.entities
            .iter()
            .map(|(&id, groups)| (id, newest_name(groups.values().collect(), self.days_of(id))))
            .collect()
    }
}

/// The winner of [`ScalarSummary::aggregate_newest_name`] among one entity's names.
fn newest_name(all: Vec<&ScalarGroup<String>>, entity_days: &[(i32, u32)]) -> String {
    let best = all.iter().map(|group| group.timed_session_count).max().unwrap_or(0);
    let is_strong =
        |group: &ScalarGroup<String>| group.timed_session_count >= VARIANT_MIN_SESSIONS && group.timed_session_count as f64 >= best as f64 * VARIANT_MIN_SHARE;
    let winner = newest_winner(all.clone(), entity_days, false);
    if !is_strong(winner) {
        return winner.value.clone();
    }
    let strong: Vec<(Vec<u16>, &String)> = all
        .into_iter()
        .filter(|group| is_strong(group))
        .map(|group| (utf16(&group.value), &group.value))
        .collect();
    // The variants connected to the winner through any chain of close strong names, so the group is
    // the same whichever of them is newest.
    let mut variants: Vec<usize> = strong.iter().position(|(_, name)| **name == winner.value).into_iter().collect();
    let mut next = 0;
    while next < variants.len() {
        for (at, (name, _)) in strong.iter().enumerate() {
            if !variants.contains(&at) && edit_distance(name, &strong[variants[next]].0) <= VARIANT_MAX_EDIT_DISTANCE {
                variants.push(at);
            }
        }
        next += 1;
    }
    let shortest = variants
        .into_iter()
        .map(|at| &strong[at])
        .min_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    shortest.expect("the winner is one of them").1.clone()
}

/// A JS string's units, which its length, indexing and `<` go by.
fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn edit_distance(a: &[u16], b: &[u16]) -> usize {
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, unit) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, other) in b.iter().enumerate() {
            let replaced = previous[j] + usize::from(unit != other);
            row.push(replaced.min(previous[j + 1] + 1).min(row[j] + 1));
        }
        previous = row;
    }
    previous[b.len()]
}

impl<T: Eq + Hash + crate::memory::HeapSize> ScalarSummary<T> {
    /// (value groups, approximate bytes) held.
    pub fn memory(&self) -> (usize, usize) {
        let mut rows = 0;
        let mut bytes = 0;
        for groups in self.entities.values() {
            rows += groups.len();
            bytes += crate::memory::MAP_ENTRY_OVERHEAD + std::mem::size_of::<(i64, IndexMap<T, ScalarGroup<T>>)>();
            for (key, group) in groups {
                bytes += crate::memory::MAP_ENTRY_OVERHEAD + std::mem::size_of::<(T, ScalarGroup<T>)>() + key.heap_size() + group.value.heap_size();
            }
        }
        for entity in self.session_days.values() {
            bytes += crate::memory::MAP_ENTRY_OVERHEAD
                + std::mem::size_of::<(i64, EntitySessionDays)>()
                + entity.days.capacity() * std::mem::size_of::<(i32, u32)>();
        }
        (rows, bytes)
    }
}

/// Sessions a value needs before it can win by being the newest.
const NEWEST_MIN_SESSIONS: usize = 2;

/// Share of the sessions of the best supported value a value needs before it can win by being the
/// newest, so a few sessions that mislabel an entity cannot override a value many sessions agree on.
const NEWEST_MIN_SHARE: f64 = 0.05;

/// Share of the sessions seen since its first session a value needs to win by being the newest
/// even below [`NEWEST_MIN_SHARE`] overall: a value that took over (Blizzard fixing a quest's zone)
/// is most of what is seen since it first appeared, a mislabel never is.
const NEWEST_MIN_SHARE_SINCE_FIRST: f64 = 0.5;

/// Sessions are counted per day of server time.
const SECONDS_PER_DAY: f64 = 86_400.0;

/// Sessions a value needs before it can win by being the highest.
const HIGHEST_MIN_SESSIONS: usize = 2;

impl ScalarSummary<Num> {
    /// aggregate.ts `aggregateHighestScalarSummary`, for numbers that grow while an entity is
    /// observed (a quest revealing its objectives in stages): the highest value seen in at least
    /// [`HIGHEST_MIN_SESSIONS`] sessions with a server time wins, so a single odd sample cannot.
    /// Without such a value, the default policy decides.
    pub fn aggregate_highest(&self) -> IndexMap<i64, Num> {
        self.entities
            .iter()
            .map(|(&id, groups)| {
                let mut highest: Vec<&ScalarGroup<Num>> = groups.values().filter(|group| group.timed_session_count >= HIGHEST_MIN_SESSIONS).collect();
                // `(a, b) => b.value - a.value`, stable.
                highest.sort_by(|a, b| {
                    let difference = b.value.0 - a.value.0;
                    difference.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
                });
                let winner = highest.first().copied().unwrap_or_else(|| {
                    let mut all: Vec<&ScalarGroup<Num>> = groups.values().collect();
                    all.sort_by(|a, b| default_order(a, b));
                    all[0]
                });
                (id, winner.value)
            })
            .collect()
    }
}

/// Sessions a name needs to count as a variant, and its share of the sessions of the best supported name.
const VARIANT_MIN_SESSIONS: usize = 5;

const VARIANT_MIN_SHARE: f64 = 0.25;

/// Gendered forms of one name differ by an ending or two ("Kanonier"/"Kanonierin").
const VARIANT_MAX_EDIT_DISTANCE: usize = 3;

/// Sessions a value needs before it can win by agreement.
const AGREED_MIN_SESSIONS: usize = 2;

/// How many times more sessions than the runner-up the winning value needs.
const AGREED_MIN_LEAD: usize = 2;

/// Newest first, like the TS comparator `b - a`. A total order, as `sort_by` requires: NaN
/// (never recorded in real traces) sorts as the oldest instead of comparing equal to all.
fn newest_first(a: f64, b: f64) -> Ordering {
    let key = |x: f64| if x.is_nan() { f64::NEG_INFINITY } else { x + 0.0 };
    key(b).partial_cmp(&key(a)).expect("NaN was mapped away")
}

fn day_of(server_time: f64) -> i32 {
    (server_time / SECONDS_PER_DAY).floor() as i32
}

fn record_day(days: &mut Vec<(i32, u32)>, day: i32) {
    match days.binary_search_by_key(&day, |&(seen, _)| seen) {
        Ok(at) => days[at].1 += 1,
        Err(at) => days.insert(at, (day, 1)),
    }
}

/// For each day the entity was seen, the sessions of the entity from that day on, oldest day first.
fn sessions_from_day_on(entity_days: &[(i32, u32)]) -> Vec<(i32, u32)> {
    let mut from_day_on = 0;
    let mut days = entity_days.to_vec();
    for (_, count) in days.iter_mut().rev() {
        from_day_on += *count;
        *count = from_day_on;
    }
    days
}

fn first_day<T>(group: &ScalarGroup<T>) -> Option<i32> {
    group.first_day
}

/// The share of the timed sessions since the group's first day that saw the group's value. The
/// day of the first session counts whole, so sessions of that day before it count against it.
fn share_since_first<T>(group: &ScalarGroup<T>, sessions_from_day_on: &[(i32, u32)]) -> f64 {
    let Some(first_day) = first_day(group) else {
        return 0.0;
    };
    let from_first_day = sessions_from_day_on
        .binary_search_by_key(&first_day, |&(day, _)| day)
        .map_or(0, |at| sessions_from_day_on[at].1);
    group.timed_session_count as f64 / f64::from(from_first_day)
}

/// The winner of [`ScalarSummary::aggregate_newest`] among one entity's values, of which there is at least one.
/// Only values seen in [`NEWEST_MIN_SESSIONS`] sessions can win by being newest, and of those only
/// the ones with [`NEWEST_MIN_SHARE`] of the best supported value's sessions or
/// [`NEWEST_MIN_SHARE_SINCE_FIRST`] of the sessions since their first.
fn newest_winner<'a, T>(mut all: Vec<&'a ScalarGroup<T>>, entity_days: &[(i32, u32)], taken_over: bool) -> &'a ScalarGroup<T> {
    let best = all.iter().map(|group| group.timed_session_count).max().unwrap_or(0);
    let from_day_on = std::cell::OnceCell::new();
    let mut candidates: Vec<&ScalarGroup<T>> = all
        .iter()
        .copied()
        .filter(|g| {
            g.timed_session_count >= NEWEST_MIN_SESSIONS
                && (g.timed_session_count as f64 >= best as f64 * NEWEST_MIN_SHARE
                    || share_since_first(g, from_day_on.get_or_init(|| sessions_from_day_on(entity_days))) >= NEWEST_MIN_SHARE_SINCE_FIRST)
        })
        .collect();
    if taken_over {
        let from_day_on = from_day_on.get_or_init(|| sessions_from_day_on(entity_days));
        let takers: Vec<&ScalarGroup<T>> = candidates
            .iter()
            .copied()
            .filter(|g| share_since_first(g, from_day_on) >= NEWEST_MIN_SHARE_SINCE_FIRST)
            .collect();
        candidates.retain(|g| !takers.iter().any(|taker| first_day(taker) > first_day(g)));
    }
    // Candidates were seen in timed sessions, so they all have a newest session time.
    candidates.sort_by(|a, b| newest_first(session_time(a), session_time(b)).then_with(|| default_order(a, b)));
    if let Some(winner) = candidates.first() {
        return winner;
    }
    all.sort_by(|a, b| default_order(a, b));
    all[0]
}

/// Values seen in no session with a server time sort as the oldest.
fn session_time<T>(group: &ScalarGroup<T>) -> f64 {
    group.newest_session_time.unwrap_or(f64::NEG_INFINITY)
}

fn default_order<T>(a: &ScalarGroup<T>, b: &ScalarGroup<T>) -> Ordering {
    b.confidence
        .cmp(&a.confidence)
        .then_with(|| b.count.cmp(&a.count))
        // `latest_t` is relative to the start of its session, so it only compares values of one session.
        .then_with(|| newest_first(session_time(a), session_time(b)))
        // Only the observations of the newest session are comparable; untimed groups fall back to latest_t.
        .then_with(|| match (a.newest_session_t, b.newest_session_t) {
            (Some(a_t), Some(b_t)) => newest_first(a_t, b_t),
            _ => newest_first(a.latest_t, b.latest_t),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::sessions::ContributorId;

    fn obs(entity: i64, value: &str, confidence: Confidence, t: f64, session: SessionId) -> Observation<String> {
        Observation {
            entity_id: entity,
            value: value.to_owned(),
            confidence,
            t,
            session,
        }
    }

    #[test]
    fn higher_confidence_beats_more_observations() {
        let mut sessions = Sessions::default();
        let s = sessions.add(None, ContributorId(0));
        let mut summary = ScalarSummary::default();
        summary.add(
            [
                obs(1, "low", Confidence::Low, 1.0, s),
                obs(1, "low", Confidence::Low, 2.0, s),
                obs(1, "high", Confidence::High, 3.0, s),
            ],
            &sessions,
        );
        assert_eq!(summary.aggregate()[&1], "high");
    }

    #[test]
    fn a_full_tie_goes_to_the_value_seen_first() {
        let mut sessions = Sessions::default();
        let s = sessions.add(None, ContributorId(0));
        let mut summary = ScalarSummary::default();
        summary.add(
            [obs(1, "first", Confidence::Medium, 5.0, s), obs(1, "second", Confidence::Medium, 5.0, s)],
            &sessions,
        );
        assert_eq!(summary.aggregate()[&1], "first");
    }

    #[test]
    fn newest_wins_only_with_two_timed_sessions() {
        let mut sessions = Sessions::default();
        let old_a = sessions.add(Some(100.0), ContributorId(0));
        let old_b = sessions.add(Some(200.0), ContributorId(0));
        let new = sessions.add(Some(300.0), ContributorId(0));
        let mut summary = ScalarSummary::default();
        summary.add([obs(1, "Old Name", Confidence::High, 1.0, old_a)], &sessions);
        summary.add([obs(1, "Old Name", Confidence::High, 1.0, old_b)], &sessions);
        summary.add([obs(1, "New Name", Confidence::High, 1.0, new)], &sessions);
        // "New Name" is newest but seen in one session only; "Old Name" qualifies.
        assert_eq!(summary.aggregate_newest()[&1], "Old Name");
        let newer = sessions.add(Some(400.0), ContributorId(0));
        summary.add([obs(1, "New Name", Confidence::High, 1.0, newer)], &sessions);
        assert_eq!(summary.aggregate_newest()[&1], "New Name");
    }

    #[test]
    fn should_not_let_a_newest_value_with_a_small_share_of_the_sessions_win() {
        assert_eq!(seen_in_sessions(&[("Corruptor's", 100), ("Minion's", 4)]).aggregate_newest()[&1], "Corruptor's");
    }

    #[test]
    fn should_let_a_newest_value_with_enough_of_the_sessions_win() {
        assert_eq!(seen_in_sessions(&[("Old Name", 100), ("New Name", 5)]).aggregate_newest()[&1], "New Name");
        assert_eq!(seen_in_sessions(&[("Old Name", 100), ("New Name", 10)]).aggregate_newest()[&1], "New Name");
    }

    #[test]
    fn should_not_let_a_newest_name_with_a_small_share_of_the_sessions_win() {
        assert_eq!(newest_name_of(&[("Corruptor's", 100), ("Minion's", 4)]), "Corruptor's");
    }

    /// Entity 1's values after one session per `(value, day)`, each an hour into its day.
    fn seen_on_days(sessions_by_value_and_day: &[(&str, u32)]) -> ScalarSummary<String> {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        for &(value, day) in sessions_by_value_and_day {
            let session = sessions.add(Some(f64::from(day) * SECONDS_PER_DAY + 3600.0), ContributorId(0));
            summary.add([obs(1, value, Confidence::High, 1.0, session)], &sessions);
        }
        summary
    }

    fn repeated(value: &str, days: std::ops::Range<u32>, per_day: usize) -> Vec<(&str, u32)> {
        days.flat_map(|day| std::iter::repeat_n((value, day), per_day)).collect()
    }

    #[test]
    fn should_let_a_value_that_took_over_win_though_it_has_a_small_share_of_all_sessions() {
        let mut sessions = repeated("Dungeon", 0..40, 50);
        sessions.extend(repeated("Dungeon", 40..45, 2));
        sessions.extend(repeated("Outside", 40..46, 10));
        assert_eq!(seen_on_days(&sessions).aggregate_newest()[&1], "Outside");
    }

    #[test]
    fn should_not_let_a_value_seen_among_the_others_throughout_win_with_a_small_share() {
        let mut sessions = repeated("Corruptor's", 0..45, 50);
        sessions.extend(repeated("Minion's", 0..45, 1));
        sessions.push(("Minion's", 45));
        assert_eq!(seen_on_days(&sessions).aggregate_newest()[&1], "Corruptor's");
    }

    #[test]
    fn should_not_let_a_value_that_took_over_win_with_a_single_session() {
        let mut sessions = repeated("Dungeon", 0..45, 50);
        sessions.push(("Outside", 45));
        assert_eq!(seen_on_days(&sessions).aggregate_newest()[&1], "Dungeon");
    }

    #[test]
    fn should_let_a_value_win_that_took_over_though_the_old_one_is_still_reported_in_the_newest_sessions() {
        let mut sessions = repeated("Dungeon", 0..40, 50);
        sessions.extend(repeated("Dungeon", 40..46, 5));
        sessions.extend(repeated("Outside", 40..46, 50));
        sessions.push(("Dungeon", 46));
        let summary = seen_on_days(&sessions);
        assert_eq!(summary.aggregate_newest()[&1], "Dungeon");
        assert_eq!(summary.aggregate_newest_taken_over()[&1], "Outside");
    }

    #[test]
    fn should_decide_as_without_taking_over_when_no_value_first_appeared_later_and_dominates() {
        let mut sessions = repeated("Corruptor's", 0..45, 50);
        sessions.extend(repeated("Minion's", 0..45, 10));
        sessions.push(("Minion's", 45));
        let summary = seen_on_days(&sessions);
        assert_eq!(summary.aggregate_newest_taken_over(), summary.aggregate_newest());
    }

    #[test]
    fn should_count_a_session_that_observed_two_values_of_an_entity_once_in_the_share_since_first() {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        let day = |day: u32, hour: u32| Some(f64::from(day) * SECONDS_PER_DAY + f64::from(hour) * 3600.0);
        for _ in 0..200 {
            let session = sessions.add(day(0, 1), ContributorId(0));
            summary.add([obs(1, "Old", Confidence::High, 1.0, session)], &sessions);
        }
        for _ in 0..4 {
            let session = sessions.add(day(1, 1), ContributorId(0));
            summary.add([obs(1, "Old", Confidence::High, 1.0, session)], &sessions);
        }
        for _ in 0..3 {
            let session = sessions.add(day(1, 2), ContributorId(0));
            summary.add(
                [obs(1, "Old", Confidence::High, 1.0, session), obs(1, "New", Confidence::High, 2.0, session)],
                &sessions,
            );
        }
        for _ in 0..3 {
            let session = sessions.add(day(1, 3), ContributorId(0));
            summary.add([obs(1, "New", Confidence::High, 1.0, session)], &sessions);
        }
        // "New" is in 6 of the 10 sessions of day 1, and in under 5% of all sessions.
        assert_eq!(summary.aggregate_newest()[&1], "New");
        assert_eq!(summary.aggregate_newest_taken_over()[&1], "New");
    }

    /// A quest revealing its objectives in stages: one, then two. The higher count wins once two
    /// timed sessions saw it; seen in one, the default policy decides.
    #[test]
    fn the_highest_count_wins_only_with_two_timed_sessions() {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        let count = |value: f64, session| Observation {
            entity_id: 1,
            value: Num(value),
            confidence: Confidence::Low,
            t: 1.0,
            session,
        };
        for _ in 0..3 {
            let session = sessions.add(Some(100.0), ContributorId(0));
            summary.add([count(1.0, session), count(1.0, session)], &sessions);
        }
        let first = sessions.add(Some(200.0), ContributorId(0));
        summary.add([count(2.0, first)], &sessions);
        assert_eq!(summary.aggregate_highest()[&1], Num(1.0), "seen in one session only");
        let second = sessions.add(Some(300.0), ContributorId(0));
        summary.add([count(2.0, second)], &sessions);
        assert_eq!(summary.aggregate_highest()[&1], Num(2.0));
    }

    /// Entity 1's values after one observation of each: (value, server time, t within its session).
    fn seen_once(values: &[(&str, Option<f64>, f64)]) -> ScalarSummary<String> {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        for &(value, server_time, t) in values {
            let session = sessions.add(server_time, ContributorId(0));
            summary.add([obs(1, value, Confidence::High, t, session)], &sessions);
        }
        summary
    }

    #[test]
    fn a_tie_goes_to_the_newest_session_not_to_a_later_time_within_an_older_one() {
        let summary = seen_once(&[("Older", Some(100.0), 3000.0), ("Newer", Some(200.0), 10.0)]);
        assert_eq!(summary.aggregate()[&1], "Newer");
    }

    #[test]
    fn a_tie_goes_to_a_session_with_a_server_time() {
        let summary = seen_once(&[("Untimed", None, 3000.0), ("Timed", Some(200.0), 10.0)]);
        assert_eq!(summary.aggregate()[&1], "Timed");
    }

    #[test]
    fn a_tie_compares_the_time_within_the_newest_session_not_the_latest_time_of_any_session() {
        let summary = seen_once(&[
            ("A", Some(100.0), 3000.0),
            ("A", Some(200.0), 10.0),
            ("B", Some(150.0), 5.0),
            ("B", Some(200.0), 50.0),
        ]);
        assert_eq!(summary.aggregate()[&1], "B");
    }

    #[test]
    fn a_tie_ignores_the_time_within_an_older_session_added_after_the_newest() {
        let summary = seen_once(&[
            ("A", Some(200.0), 10.0),
            ("A", Some(100.0), 3000.0),
            ("B", Some(200.0), 50.0),
            ("B", Some(100.0), 5.0),
        ]);
        assert_eq!(summary.aggregate()[&1], "B");
    }

    /// Observers walk stream by stream, so one session's times can go backwards.
    #[test]
    fn a_tie_takes_the_latest_time_within_a_session_not_the_last_observed() {
        let mut sessions = Sessions::default();
        let (first, second) = (sessions.add(Some(200.0), ContributorId(0)), sessions.add(Some(200.0), ContributorId(0)));
        let mut summary = ScalarSummary::default();
        summary.add(
            [obs(1, "A", Confidence::High, 50.0, first), obs(1, "A", Confidence::High, 10.0, first)],
            &sessions,
        );
        summary.add(
            [obs(1, "B", Confidence::High, 20.0, second), obs(1, "B", Confidence::High, 15.0, second)],
            &sessions,
        );
        assert_eq!(summary.aggregate()[&1], "A");
    }

    #[test]
    fn a_tie_takes_the_latest_time_of_every_session_at_the_newest_server_time() {
        let summary = seen_once(&[
            ("A", Some(200.0), 40.0),
            ("A", Some(200.0), 10.0),
            ("B", Some(200.0), 20.0),
            ("B", Some(200.0), 30.0),
        ]);
        assert_eq!(summary.aggregate()[&1], "A");
    }

    #[test]
    fn a_tie_between_sessions_without_a_server_time_goes_to_the_later_time_within_the_session() {
        let summary = seen_once(&[("Early", None, 10.0), ("Late", None, 20.0)]);
        assert_eq!(summary.aggregate()[&1], "Late");
    }

    /// Entity 1's values, each seen in that many sessions, one session newer than the one before.
    fn seen_in_sessions(values: &[(&str, usize)]) -> ScalarSummary<String> {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        let mut time = 0.0;
        for &(value, count) in values {
            for _ in 0..count {
                time += 100.0;
                let session = sessions.add(Some(time), ContributorId(0));
                summary.add([obs(1, value, Confidence::High, 1.0, session)], &sessions);
            }
        }
        summary
    }

    fn newest_name_of(values: &[(&str, usize)]) -> String {
        seen_in_sessions(values).aggregate_newest_name()[&1].clone()
    }

    #[test]
    fn the_shortest_of_the_well_supported_variants_of_a_name_wins_whichever_is_newest() {
        assert_eq!(
            newest_name_of(&[("Kanonier von Stormwind", 8), ("Kanonierin von Stormwind", 10)]),
            "Kanonier von Stormwind"
        );
        assert_eq!(
            newest_name_of(&[("Kanonierin von Stormwind", 10), ("Kanonier von Stormwind", 8)]),
            "Kanonier von Stormwind"
        );
        assert_eq!(newest_name_of(&[("Kanonierin", 10), ("Kanonier", 10), ("Kanoniere", 10)]), "Kanonier");
        assert_eq!(newest_name_of(&[("Wache", 20), ("Wachen", 20)]), "Wache");
    }

    #[test]
    fn the_alphabetically_first_of_two_variants_of_equal_length_wins() {
        assert_eq!(newest_name_of(&[("Magicus", 6), ("Magicum", 6)]), "Magicum");
        assert_eq!(newest_name_of(&[("Magicum", 6), ("Magicus", 6)]), "Magicum");
    }

    #[test]
    fn the_newest_name_wins_over_variants_with_too_few_sessions_or_too_small_a_share() {
        assert_eq!(newest_name_of(&[("Kanonier", 40), ("Kanonierin", 4)]), "Kanonierin");
        assert_eq!(newest_name_of(&[("Kanonier", 100), ("Kanonierin", 10)]), "Kanonierin");
        assert_eq!(
            newest_name_of(&[("Kanonier", 20), ("Kanonierin", 5)]),
            "Kanonier",
            "exactly the minimum of both"
        );
        assert_eq!(
            newest_name_of(&[("Kanonier", 8), ("Kanonierin", 4)]),
            "Kanonierin",
            "enough of a share, too few sessions"
        );
        // A weak variant of a strong newest name is not considered, however short.
        assert_eq!(newest_name_of(&[("Kanonier", 4), ("Kanonierin", 40)]), "Kanonierin");
    }

    #[test]
    fn the_newest_name_wins_over_names_that_are_not_its_variants() {
        assert_eq!(newest_name_of(&[("Axle Smoothslice", 10), ("Edine Sharphorn", 10)]), "Edine Sharphorn");
        assert_eq!(newest_name_of(&[("Wache", 10), ("Wachenab", 10)]), "Wache", "3 edits apart");
        assert_eq!(newest_name_of(&[("Wache", 10), ("Wachenabc", 10)]), "Wachenabc", "4 edits apart");
    }

    #[test]
    fn the_same_variant_of_a_chain_wins_whichever_end_of_the_chain_is_newest() {
        assert_eq!(newest_name_of(&[("Wachenab", 10), ("Wache", 10), ("Wachenabcd", 10)]), "Wache");
        assert_eq!(newest_name_of(&[("Wache", 10), ("Wachenabcd", 10), ("Wachenab", 10)]), "Wache");
    }

    #[test]
    fn the_newest_name_wins_over_a_variant_with_enough_sessions_but_just_too_small_a_share() {
        assert_eq!(newest_name_of(&[("Kanonier", 26), ("Kanonierin", 6)]), "Kanonierin");
    }

    /// JS compares lengths in UTF-16 units: 4 against 5, though 8 bytes against 7.
    #[test]
    fn the_shortest_name_is_the_one_with_the_fewest_units_of_a_js_string() {
        assert_eq!(newest_name_of(&[("ÄÄÄÄ", 10), ("ÄÄaaa", 10)]), "ÄÄÄÄ");
    }

    #[test]
    fn a_single_name_wins() {
        assert_eq!(newest_name_of(&[("Kanonier", 1)]), "Kanonier");
    }

    #[test]
    fn the_distance_between_names_counts_the_units_of_a_js_string() {
        let distance = |a: &str, b: &str| edit_distance(&utf16(a), &utf16(b));
        assert_eq!(distance("Wache", "Wache"), 0);
        assert_eq!(distance("", "Wache"), 5);
        assert_eq!(distance("Kanonier", "Kanonierin"), 2);
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("ä", "a"), 1);
        assert_eq!(distance("𝄞", ""), 2, "two units");
    }

    #[test]
    fn agreement_picks_the_value_of_the_most_sessions_not_the_newest() {
        assert_eq!(seen_in_sessions(&[("Tailor", 3), ("Leatherworker", 1)]).aggregate_agreed()[&1], "Tailor");
    }

    /// Not in the TS tests: sessions decide, not how often one session observed a value.
    #[test]
    fn agreement_counts_sessions_not_observations() {
        let mut sessions = Sessions::default();
        let mut summary = ScalarSummary::default();
        let one = sessions.add(Some(100.0), ContributorId(0));
        summary.add((0..10).map(|t| obs(1, "Leatherworker", Confidence::High, f64::from(t), one)), &sessions);
        for time in [200.0, 300.0, 400.0] {
            let session = sessions.add(Some(time), ContributorId(0));
            summary.add([obs(1, "Tailor", Confidence::High, 1.0, session)], &sessions);
        }
        assert_eq!(summary.aggregate_agreed()[&1], "Tailor");
    }

    #[test]
    fn agreement_leaves_out_a_value_seen_in_only_one_session() {
        assert!(seen_in_sessions(&[("Tailor", 1)]).aggregate_agreed().is_empty());
    }

    #[test]
    fn agreement_needs_twice_the_sessions_of_the_runner_up() {
        assert_eq!(seen_in_sessions(&[("Tailor", 4), ("Leatherworker", 2)]).aggregate_agreed()[&1], "Tailor");
        assert!(seen_in_sessions(&[("Tailor", 3), ("Leatherworker", 2)]).aggregate_agreed().is_empty());
    }

    #[test]
    fn an_uncontested_value_wins_from_a_single_session_with_or_without_a_server_time() {
        assert_eq!(seen_in_sessions(&[("Tailor", 1)]).aggregate_agreed_or_uncontested()[&1], "Tailor");
        assert_eq!(seen_once(&[("Tailor", None, 1.0)]).aggregate_agreed_or_uncontested()[&1], "Tailor");
    }

    #[test]
    fn a_contested_value_still_needs_agreement() {
        assert!(seen_in_sessions(&[("Tailor", 1), ("Leatherworker", 1)])
            .aggregate_agreed_or_uncontested()
            .is_empty());
        assert!(seen_in_sessions(&[("Tailor", 3), ("Leatherworker", 2)])
            .aggregate_agreed_or_uncontested()
            .is_empty());
    }

    #[test]
    fn agreement_only_counts_sessions_with_a_server_time() {
        let mut sessions = Sessions::default();
        let untimed = sessions.add(None, ContributorId(0));
        let timed = sessions.add(Some(200.0), ContributorId(0));
        let mut summary = ScalarSummary::default();
        summary.add(
            [obs(1, "Tailor", Confidence::High, 1.0, untimed), obs(1, "Tailor", Confidence::High, 1.0, timed)],
            &sessions,
        );
        assert!(summary.aggregate_agreed().is_empty());
    }
}
