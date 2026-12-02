//! The episode store's binary format: an episode as compact bytes and back, field by field, in
//! the shared format of [`spill`] (varints, exact floats, length-prefixed lists).
//!
//! Each type lists its fields once, in [`codec_struct`]: a field added to the model does not
//! compile until it is listed here too. Changing the layout means a new
//! [`super::FORMAT_VERSION`].

use crate::model::{
    CompletedChange, CompletedSource, CompletedTimeline, Faction, GiverKind, GiverRef, OfferSnapshot, OfferSource, OfferedQuest, PlayerContext,
    QuestClientInfo, QuestEpisode, QuestEvent, QuestEventKind, TimedValue,
};
use spill::{codec_enum, codec_struct};
pub use spill::{read_varint, write_varint, Decode, Encode, Input};

codec_enum!(GiverKind { Npc = 0, Object = 1, Item = 2 });
codec_enum!(Faction { Alliance = 0, Horde = 1, Neutral = 2 });
codec_enum!(CompletedSource { Modern = 0, Legacy = 1 });
codec_enum!(QuestEventKind {
    Detail = 0,
    Accepted = 1,
    Progress = 2,
    Complete = 3,
    TurnedIn = 4,
    Abandoned = 5,
    Removed = 6,
});
codec_enum!(OfferSource { Gossip = 0, Greeting = 1, Detail = 2 });

codec_struct!(TimedValue<T> { t, v });
codec_struct!(GiverRef { kind, id });
codec_struct!(PlayerContext { race_id, class_id, faction });
codec_struct!(CompletedChange { t, add, remove });
codec_struct!(CompletedTimeline { source, initial, changes });
codec_struct!(QuestEvent { t, kind, quest_id, giver });
codec_struct!(OfferedQuest {
    id,
    trivial,
    frequency,
    repeatable
});
codec_struct!(OfferSnapshot {
    t,
    source,
    giver,
    available,
    unresolved_titles,
    active,
    list_complete,
});
codec_struct!(QuestClientInfo {
    is_breadcrumb,
    quest_line_id,
    classification,
});
codec_struct!(QuestEpisode {
    key,
    contributor_id,
    character_key,
    submission_ids,
    session_name,
    session_order,
    interface_version,
    locale,
    player,
    duration,
    levels,
    completed,
    quest_log,
    quest_events,
    offers,
    quest_info,
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn round_trip<T: Encode + Decode + PartialEq + std::fmt::Debug>(value: &T) -> usize {
        let mut bytes = Vec::new();
        value.encode(&mut bytes);
        let mut input = Input::new(&bytes);
        assert_eq!(&T::decode(&mut input).unwrap(), value);
        assert!(input.is_empty(), "every byte read back");
        bytes.len()
    }

    fn episode() -> QuestEpisode {
        let giver = Some(GiverRef {
            kind: GiverKind::Object,
            id: 300_142,
        });
        QuestEpisode {
            key: "1790813100.5:1790813100.25".into(),
            contributor_id: "0f3a".into(),
            character_key: "0f3a:2".into(),
            submission_ids: vec!["a".into(), "b".into()],
            session_name: None,
            session_order: 7,
            interface_version: Some(16001),
            locale: Some("deDE".into()),
            player: PlayerContext {
                race_id: Some(2),
                class_id: None,
                faction: Some(Faction::Horde),
            },
            duration: 3600.5,
            levels: vec![TimedValue { t: 0.0, v: 12 }, TimedValue { t: 1800.25, v: 13 }],
            completed: Some(CompletedTimeline {
                source: CompletedSource::Legacy,
                initial: vec![1, 2, 92514],
                changes: vec![CompletedChange {
                    t: 5.0,
                    add: Some(vec![3]),
                    remove: None,
                }],
            }),
            quest_log: vec![TimedValue { t: 0.0, v: vec![] }, TimedValue { t: 9.0, v: vec![4, -5] }],
            quest_events: vec![QuestEvent {
                t: 9.0,
                kind: QuestEventKind::Accepted,
                quest_id: 4,
                giver,
            }],
            offers: vec![OfferSnapshot {
                t: 8.5,
                source: OfferSource::Greeting,
                giver,
                available: vec![OfferedQuest {
                    id: 4,
                    trivial: Some(false),
                    frequency: Some(2),
                    repeatable: None,
                }],
                unresolved_titles: Some(vec!["Ü title".into()]),
                active: Some(vec![]),
                list_complete: true,
            }],
            quest_info: Some(BTreeMap::from([(
                4,
                QuestClientInfo {
                    is_breadcrumb: Some(true),
                    quest_line_id: None,
                    classification: Some(6),
                },
            )])),
        }
    }

    #[test]
    fn an_episode_round_trips_with_every_kind_of_field_set() {
        round_trip(&episode());
    }

    #[test]
    fn an_episode_with_every_option_empty_round_trips() {
        let empty = QuestEpisode {
            session_name: None,
            interface_version: None,
            locale: None,
            player: PlayerContext::default(),
            completed: None,
            quest_info: None,
            ..episode()
        };
        round_trip(&empty);
    }

    #[test]
    fn truncated_or_corrupt_bytes_fail_instead_of_decoding_garbage() {
        let mut bytes = Vec::new();
        episode().encode(&mut bytes);
        for cut in [0, 1, bytes.len() / 2, bytes.len() - 1] {
            assert!(QuestEpisode::decode(&mut Input::new(&bytes[..cut])).is_err(), "cut at {cut}");
        }
        // A length far beyond the bytes left fails up front.
        let mut huge = Vec::new();
        write_varint(&mut huge, u64::MAX >> 1);
        assert!(Vec::<i64>::decode(&mut Input::new(&huge)).is_err());
        assert!(bool::decode(&mut Input::new(&[2])).is_err());
    }
}
