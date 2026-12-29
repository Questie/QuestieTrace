//! What is observed as bytes, in the shared format of `spill::codec`: a value as the fold writes
//! it to disk while a run lasts, and a whole submission's observations as a run keeps them
//! between runs. Each type lists its fields once: a field added to a value does not compile
//! until it is listed here too.
//!
//! Nothing here says which version wrote the bytes. They are only read back by the build that
//! wrote them: the observer version covers this file (see `build.rs`).

use crate::aggregate::{Num, SessionGroup, SessionScalars};
use crate::observation::{Confidence, Localized, Observation, SessionId};
use crate::observe::{SessionClient, StagedLookups, StagedSession};
use crate::observers::item::{npc_drops::NpcDrop, object_drops::ObjectDrop};
use crate::observers::npc::friendly_to_faction::FactionReactionValue;
use crate::observers::quest::characters::ProfessionsValue;
use crate::observers::quest::finished_by::FinishedByFinisher;
use crate::observers::quest::objectives::{ObjectiveKind, ObjectiveSlot, Progress};
use crate::observers::quest::quest_xp::QuestXpValue;
use crate::observers::quest::reputation_reward::ReputationTurnInValue;
use crate::observers::quest::started_by::StartedByStarter;
use crate::observers::quest::trigger_end::QuestTriggerEndValue;
use crate::observers::quest::turn_in_poi::TurnInPoiValue;
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use crate::probes::Faction;
use crate::submission::{ObservedSession, ObservedSubmission};
use spill::{codec_enum, codec_struct, Decode, Encode, Error, Input, Result};
use trace_data::SessionKey;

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
    Instance = 5,
    SoftInteract = 6,
});
codec_struct!(ObjectiveSlot {
    kind,
    index,
    id,
    value,
    name,
    progress
});
codec_struct!(ProfessionsValue { level, skills });
codec_struct!(Progress { text, weak, tied, unshared });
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

// A submission's observations.

codec_struct!(Observation<T> { entity_id, value, confidence, t, session });
codec_struct!(Localized<T> { locale, value });
codec_struct!(SessionGroup<T> {
    entity_id,
    value,
    confidence,
    count,
    first_t,
    max_t,
    latest_t
});
codec_struct!(SessionScalars<T> { groups });
codec_struct!(StagedLookups {
    npc_name,
    npc_sub_name,
    quest_name,
    objectives_text,
    item_name,
    object_name
});
codec_struct!(SessionClient {
    interface_version,
    build,
    locale
});
codec_struct!(StagedSession {
    server_time,
    contributor_id,
    client,
    zone_or_sort,
    quest_name,
    quest_level,
    objectives_text,
    objective_count,
    npc_name,
    npc_sub_name,
    item_name,
    object_name,
    quest_characters,
    character_levels,
    quest_professions,
    required_level,
    objectives,
    trigger_end,
    started_by,
    finished_by,
    reputation_reward,
    quest_xp,
    quest_factions,
    turn_in_poi,
    npc_spawns,
    npc_level,
    npc_friendly_to_faction,
    npc_rank,
    npc_drops,
    object_drops,
    object_spawns,
    lookups
});
codec_struct!(ObservedSubmission {
    export_count,
    dropped_exports,
    error,
    sessions
});

/// Its key as the two numbers it is made of: [`SessionKey`] is another crate's.
impl Encode for ObservedSession {
    fn encode(&self, out: &mut Vec<u8>) {
        // Exhaustive: a field missing from the list does not compile.
        let ObservedSession { key, repeated, staged } = self;
        key.map(SessionKey::to_parts).encode(out);
        repeated.encode(out);
        staged.encode(out);
    }
}

impl Decode for ObservedSession {
    fn decode(input: &mut Input) -> Result<Self> {
        Ok(ObservedSession {
            key: Option::<(u64, u64)>::decode(input)?.map(SessionKey::from_parts),
            repeated: bool::decode(input)?,
            staged: Option::<StagedSession>::decode(input)?,
        })
    }
}

impl ObservedSubmission {
    /// The submission's observations as bytes: [`Self::from_bytes`] reads them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes);
        bytes
    }

    /// What [`Self::to_bytes`] wrote, all of it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut input = Input::new(bytes);
        let observed = Self::decode(&mut input)?;
        if !input.is_empty() {
            return Err(Error::msg("bytes are left after the submission's observations"));
        }
        Ok(observed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observers::quest::objectives::{ObjectiveKind, ObjectiveSlot};
    use crate::observers::spawn::{SpawnObservation, SpawnToken};

    fn observation<T>(entity_id: i64, value: T, t: f64) -> Observation<T> {
        Observation::new(entity_id, value, Confidence::Medium, t)
    }

    /// A session with something in fields of each kind: scalars, lists of observations with
    /// values of several shapes, and translations.
    fn session(contributor: &str) -> StagedSession {
        StagedSession {
            server_time: Some(1_790_813_100.5),
            contributor_id: Some(contributor.to_owned()),
            client: SessionClient {
                interface_version: Some(16001),
                build: Some(65432),
                locale: Some("deDE".to_owned()),
            },
            quest_name: SessionScalars::new(vec![
                observation(96659, "The Title".to_owned(), 3.0),
                observation(96659, "The Title".to_owned(), 4.0),
            ]),
            quest_level: SessionScalars::new(vec![observation(96659, Num(-0.0), f64::NAN)]),
            objectives_text: SessionScalars::new(vec![observation(96659, vec!["Kill".to_owned(), String::new(), "Ü".to_owned()], 5.0)]),
            quest_characters: vec![observation(96659, (Num(5.0), Num(2.0)), 6.0)],
            required_level: vec![observation(96659, 10.0, 7.0)],
            objectives: vec![observation(
                96659,
                vec![ObjectiveSlot {
                    kind: ObjectiveKind::Monster,
                    index: 2,
                    id: Num(20001.0),
                    value: None,
                    name: "Mob".to_owned(),
                    progress: None,
                }],
                8.0,
            )],
            npc_spawns: vec![observation(
                20001,
                SpawnObservation {
                    zone_id: 12.0,
                    x: 45.5,
                    y: 60.25,
                    token: SpawnToken::Target,
                },
                9.0,
            )],
            npc_rank: vec![observation(20001, 4, 10.0)],
            lookups: StagedLookups {
                quest_name: SessionScalars::new(vec![observation(
                    96659,
                    Localized {
                        locale: "deDE".to_owned(),
                        value: "Der Titel".to_owned(),
                    },
                    11.0,
                )]),
                ..StagedLookups::default()
            },
            ..StagedSession::default()
        }
    }

    fn submission() -> ObservedSubmission {
        ObservedSubmission {
            export_count: 2,
            dropped_exports: vec!["export 3: truncated CBOR data".to_owned()],
            error: None,
            sessions: vec![
                ObservedSession {
                    key: Some(SessionKey::from_parts((1, u64::MAX))),
                    repeated: false,
                    staged: Some(session("c0ffee")),
                },
                // A copy of the first, and one that is not Forever's.
                ObservedSession {
                    key: Some(SessionKey::from_parts((1, u64::MAX))),
                    repeated: true,
                    staged: None,
                },
                ObservedSession {
                    key: None,
                    repeated: false,
                    staged: None,
                },
            ],
        }
    }

    #[test]
    fn a_submissions_observations_read_back_as_they_were_written() {
        let written = submission();
        let bytes = written.to_bytes();
        let read = ObservedSubmission::from_bytes(&bytes).unwrap();

        assert_eq!(read.to_bytes(), bytes);
        assert_eq!((read.export_count, &read.dropped_exports, &read.error), (2, &written.dropped_exports, &None));
        let sessions: Vec<_> = read
            .sessions
            .iter()
            .map(|session| (session.key, session.repeated, session.staged.is_some()))
            .collect();
        let key = Some(SessionKey::from_parts((1, u64::MAX)));
        assert_eq!(sessions, [(key, false, true), (key, true, false), (None, false, false)]);
        let staged = read.sessions[0].staged.as_ref().unwrap();
        assert_eq!((staged.server_time, staged.contributor_id.as_deref()), (Some(1_790_813_100.5), Some("c0ffee")));
        assert_eq!(staged.client, written.sessions[0].staged.as_ref().unwrap().client);
        // Two observations of one title are one group that counts two.
        let title = &staged.quest_name.groups[0];
        assert_eq!(
            (title.entity_id, title.value.as_str(), title.count, title.latest_t),
            (96659, "The Title", 2, 4.0)
        );
        // A level of -0 observed at a time that is no number: neither is the 0 it compares equal
        // to, nor a time, once read back.
        let level = &staged.quest_level.groups[0];
        assert!(level.value.0 == 0.0 && level.value.0.is_sign_negative(), "{:?}", level.value);
        let times = [level.first_t, level.max_t, level.latest_t];
        assert!(times.iter().all(|t| t.is_nan()), "{times:?}");
        assert_eq!(staged.objectives_text.groups[0].value, ["Kill", "", "Ü"]);
        assert_eq!(staged.objectives[0].value[0].name, "Mob");
        assert_eq!((staged.npc_spawns[0].value.x, staged.npc_spawns[0].value.token), (45.5, SpawnToken::Target));
        let translated = &staged.lookups.quest_name.groups[0].value;
        assert_eq!((translated.locale.as_str(), translated.value.as_str()), ("deDE", "Der Titel"));
        // What one session holds is not another's.
        assert_ne!(
            ObservedSubmission {
                sessions: vec![ObservedSession {
                    key: None,
                    repeated: false,
                    staged: Some(session("decaf")),
                }],
                ..submission()
            }
            .to_bytes(),
            bytes
        );
    }

    #[test]
    fn bytes_that_are_not_one_submissions_observations_are_refused() {
        let bytes = submission().to_bytes();
        assert!(ObservedSubmission::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        let mut longer = bytes.clone();
        longer.push(0);
        let error = ObservedSubmission::from_bytes(&longer).err().expect("a byte is left").to_string();
        assert!(error.contains("bytes are left"), "{error}");
    }
}
