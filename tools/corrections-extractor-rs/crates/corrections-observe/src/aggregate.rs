//! [`Num`], a number as JS compares it, and one session's observations of a scalar field summed up
//! per entity and value ([`SessionScalars`]). Ports the per-session part of `extract/aggregate.ts`.
//!
//! The scalar merge, which picks one value per entity across sessions, is `merge/scalars.rs` of the
//! `corrections` crate.

use crate::js;
use crate::observation::{Confidence, Localized, Observation};
use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// A number as a scalar value: compared like `JSON.stringify` keys, so `-0` equals `0`.
#[derive(Clone, Copy, Debug)]
pub struct Num(pub f64);

impl Num {
    fn key(self) -> u64 {
        if self.0.is_nan() {
            f64::NAN.to_bits()
        } else {
            (self.0 + 0.0).to_bits()
        }
    }
}

impl PartialEq for Num {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Num {}

impl Hash for Num {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// One session's observations of a scalar field, merged per entity and value in the order they
/// were first observed. The observing thread builds it, so the fold adds one group per value
/// instead of every observation (a session repeats the same quest level hundreds of times).
pub struct SessionScalars<T> {
    pub groups: Vec<SessionGroup<T>>,
}

/// One value of one entity as a session observed it.
pub struct SessionGroup<T> {
    pub entity_id: i64,
    pub value: T,
    pub confidence: Confidence,
    pub count: usize,
    /// The first observation's t, which starts a new group's latest_t.
    pub first_t: f64,
    /// The largest t that is not NaN; NaN when every t is.
    pub max_t: f64,
    /// `Math.max` of every t: NaN when any is.
    pub latest_t: f64,
}

impl<T> Default for SessionScalars<T> {
    fn default() -> Self {
        SessionScalars { groups: Vec::new() }
    }
}

impl<T: Clone + Eq + Hash> SessionScalars<T> {
    pub fn new(observations: Vec<Observation<T>>) -> Self {
        let mut positions: HashMap<(i64, T), usize, FxBuildHasher> = HashMap::default();
        let mut groups: Vec<SessionGroup<T>> = Vec::new();
        for obs in observations {
            match positions.entry((obs.entity_id, obs.value)) {
                Entry::Occupied(at) => {
                    let group = &mut groups[*at.get()];
                    group.count += 1;
                    group.confidence = group.confidence.max(obs.confidence);
                    if obs.t > group.max_t || (group.max_t.is_nan() && !obs.t.is_nan()) {
                        group.max_t = obs.t;
                    }
                    group.latest_t = js::max(&[group.latest_t, obs.t]);
                }
                Entry::Vacant(slot) => {
                    let (entity_id, value) = slot.key().clone();
                    slot.insert(groups.len());
                    groups.push(SessionGroup {
                        entity_id,
                        value,
                        confidence: obs.confidence,
                        count: 1,
                        first_t: obs.t,
                        max_t: obs.t,
                        latest_t: obs.t,
                    });
                }
            }
        }
        SessionScalars { groups }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

impl<T: Clone + Eq + Hash> SessionScalars<Localized<T>> {
    /// Splits translations by locale, keeping the first-observed order within each.
    pub fn by_locale(self) -> impl Iterator<Item = (String, SessionScalars<T>)> {
        let mut by_locale: IndexMap<String, SessionScalars<T>> = IndexMap::new();
        for group in self.groups {
            let Localized { locale, value } = group.value;
            let part = SessionGroup {
                entity_id: group.entity_id,
                value,
                confidence: group.confidence,
                count: group.count,
                first_t: group.first_t,
                max_t: group.max_t,
                latest_t: group.latest_t,
            };
            by_locale.entry(locale).or_default().groups.push(part);
        }
        by_locale.into_iter()
    }
}
