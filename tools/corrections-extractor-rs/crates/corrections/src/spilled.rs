//! The observations of the fields with a custom merge, on disk: one log per field, keyed by entity,
//! read back one bounded segment at a time when finalize merges them.
//!
//! The fold collects about 50 KB of these per submission, so the whole archive's no longer fits in
//! memory. A merge still gets each entity's observations in fold order, and the entities in the
//! order they were first observed: the same input it got when they were kept in memory.

use crate::aggregate::Num;
use crate::observation::{Confidence, Observation, SessionId};
use crate::observers::item::{npc_drops::NpcDrop, object_drops::ObjectDrop};
use crate::observers::npc::friendly_to_faction::FactionReactionValue;
use crate::observers::quest::finished_by::FinishedByFinisher;
use crate::observers::quest::objectives::{ObjectiveKind, ObjectiveSlot, Progress};
use crate::observers::quest::quest_xp::QuestXpValue;
use crate::observers::quest::reputation_reward::ReputationTurnInValue;
use crate::observers::quest::started_by::StartedByStarter;
use crate::observers::quest::trigger_end::QuestTriggerEndValue;
use crate::observers::quest::turn_in_poi::TurnInPoiValue;
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use crate::probes::Faction;
use indexmap::IndexMap;
use spill::{codec_enum, codec_struct, Decode, Encode, Error, Input, KeyedLog, Result, WrittenLog};
use std::path::Path;

/// How much of a field's observations a merge reads back at a time, unless `--spill-segment-mib`
/// says otherwise.
pub use spill::log::SEGMENT_BYTES;

/// A field's observations being collected, in fold order.
pub struct ObservationLog<T> {
    log: KeyedLog<i64, Stored<T>>,
    segment_bytes: u64,
}

/// A field's observations, all collected.
pub struct Observations<T> {
    log: WrittenLog<i64, Stored<T>>,
    segment_bytes: u64,
}

/// An observation as stored: the log's key is its entity.
struct Stored<T> {
    value: T,
    confidence: Confidence,
    t: f64,
    session: SessionId,
}

impl<T: Encode> ObservationLog<T> {
    /// An empty log, `<dir>/<field>.bin`.
    pub fn create(dir: &Path, field: &str, segment_bytes: u64) -> Result<Self> {
        Ok(ObservationLog {
            log: KeyedLog::create(&dir.join(format!("{field}.bin")))?,
            segment_bytes,
        })
    }

    pub fn add(&mut self, observations: impl IntoIterator<Item = Observation<T>>) -> Result<()> {
        for Observation {
            entity_id,
            value,
            confidence,
            t,
            session,
        } in observations
        {
            self.log.push(&entity_id, &Stored { value, confidence, t, session })?;
        }
        Ok(())
    }

    /// Observations collected so far, and their bytes on disk.
    pub fn size(&self) -> (u64, u64) {
        (self.log.records(), self.log.bytes())
    }

    pub fn finish(self) -> Result<Observations<T>> {
        Ok(Observations {
            log: self.log.finish()?,
            segment_bytes: self.segment_bytes,
        })
    }
}

/// Each read takes the log and deletes its file: the disk frees up as finalize goes, and no field
/// is read twice.
impl<T: Decode> Observations<T> {
    /// One merged value per entity from `merge` over its observations, in the order the entities
    /// were first observed (aggregateField with a custom merge).
    pub fn merge<R>(self, mut merge: impl FnMut(&[Observation<T>]) -> R) -> Result<IndexMap<i64, R>> {
        let merged = self
            .log
            .merge(self.segment_bytes, |&entity_id, stored| merge(&observations_of(entity_id, stored)))?;
        self.log.remove()?;
        Ok(merged.into_iter().collect())
    }

    /// [`Self::merge`] with the entities spread over all cores: a few entities hold most
    /// observations, and their merges (spawn clustering) take long.
    pub fn merge_parallel<R: Send>(self, merge: impl Fn(i64, &[Observation<T>]) -> R + Sync) -> Result<IndexMap<i64, R>>
    where
        T: Send,
    {
        let merged = self
            .log
            .merge_parallel(self.segment_bytes, |&entity_id, stored| merge(entity_id, &observations_of(entity_id, stored)))?;
        self.log.remove()?;
        Ok(merged.into_iter().collect())
    }

    /// Every observation in fold order, across entities.
    pub fn for_each(self, mut each: impl FnMut(Observation<T>) -> Result<()>) -> Result<()> {
        self.log.for_each(|entity_id, stored| {
            let Stored { value, confidence, t, session } = stored;
            each(Observation {
                entity_id,
                value,
                confidence,
                t,
                session,
            })
        })?;
        self.log.remove()
    }
}

fn observations_of<T>(entity_id: i64, stored: Vec<Stored<T>>) -> Vec<Observation<T>> {
    stored
        .into_iter()
        .map(|Stored { value, confidence, t, session }| Observation {
            entity_id,
            value,
            confidence,
            t,
            session,
        })
        .collect()
}

// The values as bytes (the shared format of `spill::codec`). Each type lists its fields once: a
// field added to a value does not compile until it is listed here too.

codec_struct!(Stored<T> { value, confidence, t, session });
codec_enum!(Confidence { Low = 0, Medium = 1, High = 2 });
codec_enum!(Faction { Alliance = 0, Horde = 1 });
codec_enum!(ObjectiveKind {
    Item = 0,
    Monster = 1,
    Object = 2,
    Reputation = 3,
});
codec_enum!(SpawnToken {
    Target = 0,
    Npc = 1,
    QuestNpc = 2,
    QuestPoi = 3,
    Loot = 4,
});
codec_struct!(ObjectiveSlot {
    kind,
    index,
    id,
    value,
    name,
    progress
});
codec_struct!(Progress { text, weak });
codec_struct!(QuestTriggerEndValue { text, locations });
codec_struct!(ReputationTurnInValue {
    player_faction,
    gains,
    spillover,
    capped
});
codec_struct!(QuestXpValue { xp, player_level });
codec_struct!(NpcDrop { npc_id });
codec_struct!(ObjectDrop { object_id });
codec_struct!(SpawnObservation { zone_id, x, y, token });
codec_struct!(TurnInPoiValue { zone_id, x, y });
codec_struct!(FactionReactionValue {
    faction,
    friendly,
    session_time
});

impl Encode for SessionId {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }
}

impl Decode for SessionId {
    fn decode(input: &mut Input) -> Result<Self> {
        u32::decode(input).map(SessionId)
    }
}

impl Encode for Num {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }
}

impl Decode for Num {
    fn decode(input: &mut Input) -> Result<Self> {
        f64::decode(input).map(Num)
    }
}

/// A starter or finisher: a kind byte, then its id.
fn encode_tagged(out: &mut Vec<u8>, tag: u8, id: i64) {
    out.push(tag);
    id.encode(out);
}

impl Encode for StartedByStarter {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            StartedByStarter::Creature(id) => encode_tagged(out, 0, *id),
            StartedByStarter::Object(id) => encode_tagged(out, 1, *id),
            StartedByStarter::Item(id) => encode_tagged(out, 2, *id),
        }
    }
}

impl Decode for StartedByStarter {
    fn decode(input: &mut Input) -> Result<Self> {
        let tag = input.byte()?;
        let id = i64::decode(input)?;
        match tag {
            0 => Ok(StartedByStarter::Creature(id)),
            1 => Ok(StartedByStarter::Object(id)),
            2 => Ok(StartedByStarter::Item(id)),
            other => Err(Error::msg(format!("unknown StartedByStarter byte {other}"))),
        }
    }
}

impl Encode for FinishedByFinisher {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            FinishedByFinisher::Creature(id) => encode_tagged(out, 0, *id),
            FinishedByFinisher::Object(id) => encode_tagged(out, 1, *id),
        }
    }
}

impl Decode for FinishedByFinisher {
    fn decode(input: &mut Input) -> Result<Self> {
        let tag = input.byte()?;
        let id = i64::decode(input)?;
        match tag {
            0 => Ok(FinishedByFinisher::Creature(id)),
            1 => Ok(FinishedByFinisher::Object(id)),
            other => Err(Error::msg(format!("unknown FinishedByFinisher byte {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observers::quest::reputation_reward::FactionRecord;
    use crate::test_support::TempDir;
    use std::fmt::Debug;

    /// Writes `values` as observations of entities 1, 2, ... and reads them back.
    fn round_trip<T: Encode + Decode + Clone + PartialEq + Debug>(values: &[T]) {
        let dir = TempDir::new("spilled");
        let mut log = ObservationLog::create(&dir.0, "field", SEGMENT_BYTES).unwrap();
        let observations: Vec<Observation<T>> = values
            .iter()
            .enumerate()
            .map(|(index, value)| Observation {
                entity_id: index as i64 + 1,
                value: value.clone(),
                confidence: [Confidence::Low, Confidence::Medium, Confidence::High][index % 3],
                t: 0.1 * index as f64,
                session: SessionId(index as u32 * 7),
            })
            .collect();
        log.add(observations.clone()).unwrap();
        let mut read = Vec::new();
        log.finish()
            .unwrap()
            .for_each(|observation| {
                read.push(observation);
                Ok(())
            })
            .unwrap();
        assert_eq!(read, observations);
    }

    #[test]
    fn every_stored_value_reads_back_as_it_was_written_variant_by_variant() {
        round_trip(&[1.5, -0.0, f64::MIN_POSITIVE]);
        round_trip(&[0i64, -3, 1 << 40]);
        round_trip(&[Faction::Alliance, Faction::Horde]);
        round_trip(&[StartedByStarter::Creature(20001), StartedByStarter::Object(300_200), StartedByStarter::Item(-5)]);
        round_trip(&[FinishedByFinisher::Creature(20003), FinishedByFinisher::Object(300_201)]);
        let slot = |kind, index, id| ObjectiveSlot {
            kind,
            index,
            id: Num(id),
            value: None,
            name: String::new(),
            progress: None,
        };
        round_trip(&[vec![
            slot(ObjectiveKind::Item, 0, 25000.0),
            slot(ObjectiveKind::Monster, 2, 20001.0),
            slot(ObjectiveKind::Object, 3, 300_200.0),
            ObjectiveSlot {
                value: Some(Num(3000.0)),
                ..slot(ObjectiveKind::Reputation, 1, 93.0)
            },
            ObjectiveSlot {
                name: "Illaya Amberwind".into(),
                progress: Some(Progress {
                    text: "Listen to Illaya".into(),
                    weak: true,
                }),
                ..slot(ObjectiveKind::Monster, 4, 251902.0)
            },
        ]]);
        round_trip(&[QuestTriggerEndValue {
            text: "Ü explore".into(),
            locations: vec![(1519.0, vec![(45.5, 60.25), (1.0, 2.0)]), (12.0, vec![])],
        }]);
        round_trip(&[ReputationTurnInValue {
            player_faction: Faction::Horde,
            gains: FactionRecord::from([(72.0, 250.0), (1134.0, -25.0)]),
            spillover: FactionRecord::default(),
            capped: vec![87.0],
        }]);
        round_trip(&[QuestXpValue {
            xp: 1450.0,
            player_level: 12.0,
        }]);
        round_trip(&[NpcDrop { npc_id: 20000 }]);
        round_trip(&[ObjectDrop { object_id: 300_200 }]);
        round_trip(&[TurnInPoiValue {
            zone_id: 1519.0,
            x: 45.5,
            y: 60.25,
        }]);
        let spawn = |token| SpawnObservation {
            zone_id: 12.0,
            x: 10.0,
            y: 20.0,
            token,
        };
        round_trip(
            &[
                SpawnToken::Target,
                SpawnToken::Npc,
                SpawnToken::QuestNpc,
                SpawnToken::QuestPoi,
                SpawnToken::Loot,
            ]
            .map(spawn),
        );
        round_trip(&[
            FactionReactionValue {
                faction: Faction::Alliance,
                friendly: true,
                session_time: Some(1_790_813_100.5),
            },
            FactionReactionValue {
                faction: Faction::Horde,
                friendly: false,
                session_time: None,
            },
        ]);
    }

    #[test]
    fn a_read_deletes_the_logs_file() {
        let dir = TempDir::new("spilled-delete");
        let mut log = ObservationLog::create(&dir.0, "field", SEGMENT_BYTES).unwrap();
        log.add([Observation::new(1, 2.0, Confidence::High, 0.0)]).unwrap();
        let merged = log.finish().unwrap().merge(|observations| observations.len()).unwrap();
        assert_eq!(merged, IndexMap::from([(1, 1)]));
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    }
}
