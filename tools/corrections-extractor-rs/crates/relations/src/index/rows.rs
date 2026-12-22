//! The index's quest rows: what one session showed of one quest, at one stage, from one giver.
//!
//! A row is derived straight from the episode, with no inference:
//! - `quest_events` give `detail`, `accepted`, `progress`, `complete`, `turnedIn`, `abandoned` and
//!   `removed`, with the giver ingest resolved, if any;
//! - each offer list's `available` quests give `offered`, and its `active` ones `activeAtGiver`,
//!   with the offer's giver;
//! - every quest in a quest log change point gives `inLog`;
//! - every quest added in a completed-quests change gives `completedAdded`. The server flags a whole
//!   exclusive group complete at once, so these reveal group members nobody took. The completion
//!   history at capture start (`completed.initial`) is not a row: it is every quest the character
//!   ever completed, again in every session.
//!
//! One row per (quest, stage, giver) per session, carrying the earliest time it was seen.

use crate::model::{GiverKind, QuestEpisode, QuestEventKind, QuestId, SessionTime};
use rustc_hash::FxHashMap;

/// Stage codes, in the alphabetical order of their names: the `stages` table maps them back, and
/// sorting by code sorts like sorting by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Stage {
    Abandoned = 1,
    Accepted = 2,
    ActiveAtGiver = 3,
    Complete = 4,
    CompletedAdded = 5,
    Detail = 6,
    InLog = 7,
    Offered = 8,
    Progress = 9,
    Removed = 10,
    TurnedIn = 11,
}

impl Stage {
    pub const ALL: [Stage; 11] = [
        Stage::Abandoned,
        Stage::Accepted,
        Stage::ActiveAtGiver,
        Stage::Complete,
        Stage::CompletedAdded,
        Stage::Detail,
        Stage::InLog,
        Stage::Offered,
        Stage::Progress,
        Stage::Removed,
        Stage::TurnedIn,
    ];

    /// As the episodes and the `stages` table name it.
    pub fn name(self) -> &'static str {
        match self {
            Stage::Abandoned => "abandoned",
            Stage::Accepted => "accepted",
            Stage::ActiveAtGiver => "activeAtGiver",
            Stage::Complete => "complete",
            Stage::CompletedAdded => "completedAdded",
            Stage::Detail => "detail",
            Stage::InLog => "inLog",
            Stage::Offered => "offered",
            Stage::Progress => "progress",
            Stage::Removed => "removed",
            Stage::TurnedIn => "turnedIn",
        }
    }

    fn of_event(kind: QuestEventKind) -> Stage {
        match kind {
            QuestEventKind::Detail => Stage::Detail,
            QuestEventKind::Accepted => Stage::Accepted,
            QuestEventKind::Progress => Stage::Progress,
            QuestEventKind::Complete => Stage::Complete,
            QuestEventKind::TurnedIn => Stage::TurnedIn,
            QuestEventKind::Abandoned => Stage::Abandoned,
            QuestEventKind::Removed => Stage::Removed,
        }
    }
}

/// Giver kind codes for the `giver_kinds` table. 0 means no giver was recorded: the quest table's
/// key cannot hold NULL, so "none" is a code of its own (with giver id 0).
pub const GIVER_KINDS: [(u8, &str); 4] = [(0, "none"), (1, "npc"), (2, "object"), (3, "item")];

fn giver_code(kind: GiverKind) -> u8 {
    match kind {
        GiverKind::Npc => 1,
        GiverKind::Object => 2,
        GiverKind::Item => 3,
    }
}

/// Marks a sighting time that is not a number or does not fit: written to the index as NULL.
pub const NO_TIME: i32 = i32::MIN;

/// One quest row as the index sorts and stores it: 18 bytes on disk. Ordered by the quest table's
/// key, (quest, stage, session, giver kind, giver), then time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuestRow {
    pub quest_id: u32,
    pub stage: Stage,
    pub sid: u32,
    pub giver_kind: u8,
    pub giver_id: u32,
    /// Milliseconds into the session, or [`NO_TIME`].
    pub first_ms: i32,
}

pub const ROW_BYTES: usize = 18;

impl QuestRow {
    pub fn to_bytes(self) -> [u8; ROW_BYTES] {
        let mut bytes = [0; ROW_BYTES];
        bytes[0..4].copy_from_slice(&self.quest_id.to_le_bytes());
        bytes[4] = self.stage as u8;
        bytes[5..9].copy_from_slice(&self.sid.to_le_bytes());
        bytes[9] = self.giver_kind;
        bytes[10..14].copy_from_slice(&self.giver_id.to_le_bytes());
        bytes[14..18].copy_from_slice(&self.first_ms.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; ROW_BYTES]) -> QuestRow {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        QuestRow {
            quest_id: u32_at(0),
            stage: Stage::ALL[usize::from(bytes[4]) - 1],
            sid: u32_at(5),
            giver_kind: bytes[9],
            giver_id: u32_at(10),
            first_ms: i32::from_le_bytes(bytes[14..18].try_into().expect("4 bytes")),
        }
    }
}

/// Sightings the index could not store, counted for its `meta` table instead of failing the dump.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unstored {
    /// Quest or giver ids outside 1..=u32::MAX: the row is left out.
    pub ids_out_of_range: u64,
    /// Times that are not a number or beyond ±24 days: the row is kept with a NULL time.
    pub times_out_of_range: u64,
}

/// Turns episodes into quest rows, reusing one map so a session costs no allocation of its own.
#[derive(Default)]
pub struct RowDeriver {
    /// (quest, stage, giver kind, giver id) -> earliest time, for the session at hand.
    seen: FxHashMap<(u32, Stage, u8, u32), Option<SessionTime>>,
    pub unstored: Unstored,
}

impl RowDeriver {
    /// The rows of `episode`, stored under session id `sid`, handed to `out` in no set order.
    pub fn rows(&mut self, episode: &QuestEpisode, sid: u32, mut out: impl FnMut(QuestRow)) {
        self.seen.clear();
        for event in &episode.quest_events {
            let giver = event.giver.as_ref().map(|giver| (giver.kind, giver.id));
            self.see(event.quest_id, Stage::of_event(event.kind), giver, event.t);
        }
        for offer in &episode.offers {
            let giver = offer.giver.as_ref().map(|giver| (giver.kind, giver.id));
            for quest in &offer.available {
                self.see(quest.id, Stage::Offered, giver, offer.t);
            }
            for &quest_id in offer.active.iter().flatten() {
                self.see(quest_id, Stage::ActiveAtGiver, giver, offer.t);
            }
        }
        for change in &episode.quest_log {
            for &quest_id in &change.v {
                self.see(quest_id, Stage::InLog, None, change.t);
            }
        }
        for change in episode.completed.iter().flat_map(|completed| &completed.changes) {
            for &quest_id in change.add.iter().flatten() {
                self.see(quest_id, Stage::CompletedAdded, None, change.t);
            }
        }
        for (&(quest_id, stage, giver_kind, giver_id), &t) in &self.seen {
            let first_ms = match t.map(|t| (t * 1000.0).round()) {
                Some(ms) if ms > f64::from(NO_TIME) && ms <= f64::from(i32::MAX) => ms as i32,
                _ => {
                    self.unstored.times_out_of_range += 1;
                    NO_TIME
                }
            };
            out(QuestRow {
                quest_id,
                stage,
                sid,
                giver_kind,
                giver_id,
                first_ms,
            });
        }
    }

    fn see(&mut self, quest_id: QuestId, stage: Stage, giver: Option<(GiverKind, i64)>, t: SessionTime) {
        let id = |value: i64| u32::try_from(value).ok().filter(|&id| id > 0);
        let (giver_kind, giver_id) = match giver {
            None => (0, 0),
            Some((kind, giver_id)) => match id(giver_id) {
                Some(giver_id) => (giver_code(kind), giver_id),
                None => {
                    self.unstored.ids_out_of_range += 1;
                    return;
                }
            },
        };
        let Some(quest_id) = id(quest_id) else {
            self.unstored.ids_out_of_range += 1;
            return;
        };
        let t = Some(t).filter(|t| t.is_finite());
        let earliest = self.seen.entry((quest_id, stage, giver_kind, giver_id)).or_insert(t);
        if let (Some(new), Some(old)) = (t, *earliest) {
            if new < old {
                *earliest = Some(new);
            }
        } else if earliest.is_none() {
            *earliest = t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use crate::test_support::{event, gossip, make_episode, npc};

    fn sorted_rows(episode: &QuestEpisode) -> (Vec<QuestRow>, Unstored) {
        let mut deriver = RowDeriver::default();
        let mut rows = Vec::new();
        deriver.rows(episode, 7, |row| rows.push(row));
        rows.sort();
        (rows, deriver.unstored)
    }

    fn row(quest_id: u32, stage: Stage, giver: (u8, u32), first_ms: i32) -> QuestRow {
        QuestRow {
            quest_id,
            stage,
            sid: 7,
            giver_kind: giver.0,
            giver_id: giver.1,
            first_ms,
        }
    }

    #[test]
    fn every_source_gives_its_stage_once_per_giver_at_the_earliest_time() {
        let mut episode = make_episode();
        episode.quest_events = vec![
            event(12.5, QuestEventKind::Detail, 8922, Some(npc(230319))),
            event(13.0, QuestEventKind::Accepted, 8922, Some(npc(230319))),
            // Seen again later: still one row, at the first time.
            event(99.0, QuestEventKind::Accepted, 8922, Some(npc(230319))),
            event(500.25, QuestEventKind::TurnedIn, 8922, None),
        ];
        episode.offers = vec![gossip(10.0, npc(230319), &[8922, 84148], &[8977])];
        episode.quest_log = vec![TimedValue { t: 0.0, v: vec![] }, TimedValue { t: 13.1, v: vec![8922] }];
        episode.completed = Some(CompletedTimeline {
            source: CompletedSource::Modern,
            // The history at capture start is not a row.
            initial: vec![1, 2, 3],
            changes: vec![CompletedChange {
                t: 500.3,
                add: Some(vec![8922, 8905]),
                remove: None,
            }],
        });
        let npc_230319 = (1, 230319);
        assert_eq!(
            sorted_rows(&episode),
            (
                vec![
                    row(8905, Stage::CompletedAdded, (0, 0), 500_300),
                    row(8922, Stage::Accepted, npc_230319, 13_000),
                    row(8922, Stage::CompletedAdded, (0, 0), 500_300),
                    row(8922, Stage::Detail, npc_230319, 12_500),
                    row(8922, Stage::InLog, (0, 0), 13_100),
                    row(8922, Stage::Offered, npc_230319, 10_000),
                    row(8922, Stage::TurnedIn, (0, 0), 500_250),
                    row(8977, Stage::ActiveAtGiver, npc_230319, 10_000),
                    row(84148, Stage::Offered, npc_230319, 10_000),
                ],
                Unstored::default()
            )
        );
    }

    #[test]
    fn values_the_index_cannot_store_are_counted_not_stored_as_something_else() {
        let mut episode = make_episode();
        episode.quest_events = vec![
            event(1.0, QuestEventKind::Accepted, -5, None),
            event(1.0, QuestEventKind::Accepted, 1 << 40, None),
            event(1.0, QuestEventKind::Accepted, 100, Some(npc(1 << 40))),
            event(f64::NAN, QuestEventKind::Accepted, 200, None),
            event(30.0 * 86_400.0, QuestEventKind::TurnedIn, 200, None),
        ];
        let (rows, unstored) = sorted_rows(&episode);
        assert_eq!(
            rows,
            vec![row(200, Stage::Accepted, (0, 0), NO_TIME), row(200, Stage::TurnedIn, (0, 0), NO_TIME)]
        );
        assert_eq!(
            unstored,
            Unstored {
                ids_out_of_range: 3,
                times_out_of_range: 2
            }
        );
    }

    #[test]
    fn a_later_real_time_replaces_a_missing_one() {
        let mut episode = make_episode();
        episode.quest_events = vec![
            event(f64::NAN, QuestEventKind::Accepted, 300, None),
            event(4.0, QuestEventKind::Accepted, 300, None),
        ];
        assert_eq!(sorted_rows(&episode).0, vec![row(300, Stage::Accepted, (0, 0), 4_000)]);
    }

    #[test]
    fn rows_round_trip_through_bytes_and_sort_by_the_table_key() {
        let rows = [
            row(9, Stage::TurnedIn, (3, u32::MAX), NO_TIME),
            row(9, Stage::Abandoned, (0, 0), 0),
            row(8, Stage::TurnedIn, (1, 1), i32::MAX),
        ];
        for original in rows {
            assert_eq!(QuestRow::from_bytes(&original.to_bytes()), original);
        }
        let mut sorted = rows.to_vec();
        sorted.sort();
        assert_eq!(
            sorted.iter().map(|r| (r.quest_id, r.stage)).collect::<Vec<_>>(),
            [(8, Stage::TurnedIn), (9, Stage::Abandoned), (9, Stage::TurnedIn)]
        );
        assert!(Stage::ALL.windows(2).all(|pair| pair[0].name() < pair[1].name()), "codes follow name order");
    }
}
