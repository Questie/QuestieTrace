//! The merge of questKeys.startedBy. Port of `extract/merge/quest/startedBy.ts`.
//!
//! Per starter kind, the starters seen in enough sessions (see [`super::givers`]); no value when
//! there is none.
use crate::merge::quest::givers::supported_ids;
use crate::observation::Observation;
use crate::observers::quest::started_by::StartedByStarter;

/// The merged starters, each list ascending.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct StartedByValue {
    pub creatures: Vec<i64>,
    pub objects: Vec<i64>,
    pub items: Vec<i64>,
}

pub fn merge(observations: &[Observation<StartedByStarter>]) -> Option<StartedByValue> {
    let [creatures, objects, items] = supported_ids(observations, |starter| match *starter {
        StartedByStarter::Creature(id) => (0, id),
        StartedByStarter::Object(id) => (1, id),
        StartedByStarter::Item(id) => (2, id),
    });
    (!creatures.is_empty() || !objects.is_empty() || !items.is_empty()).then_some(StartedByValue { creatures, objects, items })
}
