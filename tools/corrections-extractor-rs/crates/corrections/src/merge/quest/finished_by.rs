//! The merge of questKeys.finishedBy. Port of `extract/merge/quest/finishedBy.ts`.
//!
//! Per finisher kind, the finishers seen in enough sessions (see [`super::givers`]); no value
//! when there is none.
use crate::merge::quest::givers::supported_ids;
use crate::observation::Observation;
use crate::observers::quest::finished_by::FinishedByFinisher;

/// The merged finishers, each list ascending.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FinishedByValue {
    pub creatures: Vec<i64>,
    pub objects: Vec<i64>,
}

pub fn merge(observations: &[Observation<FinishedByFinisher>]) -> Option<FinishedByValue> {
    let [creatures, objects] = supported_ids(observations, |finisher| match *finisher {
        FinishedByFinisher::Creature(id) => (0, id),
        FinishedByFinisher::Object(id) => (1, id),
    });
    (!creatures.is_empty() || !objects.is_empty()).then_some(FinishedByValue { creatures, objects })
}
