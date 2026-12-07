//! The observed values as bytes, in the shared format of `spill::codec`: what the fold writes to
//! disk while a run lasts. Each type lists its fields once: a field added to a value does not
//! compile until it is listed here too.

use crate::aggregate::Num;
use crate::observation::{Confidence, SessionId};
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
use spill::{codec_enum, codec_struct, Decode, Encode, Error, Input, Result};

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
