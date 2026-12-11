//! The episode index (`episodes.sqlite`): every episode ingest keeps, as SQLite tables that answer
//! trace questions in SQL ("who took quest X", "which classes", "who reached the step before").
//!
//! Ingest writes it alongside the episode store, from the same episodes in the same pass, so
//! building it costs no decoding of its own. Tables:
//! - `sessions`: one row per episode. `sid` is a dense id (1..N in ingest order: contributor,
//!   character, session order), `character_id` a dense id per character in the same order; the
//!   pseudonymous `session_key` and `character_key` are kept to find the episode elsewhere.
//! - `session_sources`: every submission that contained a session.
//! - `session_quests`: what a session showed of a quest (see [`rows`] for each stage's source),
//!   clustered by (quest_id, stage, sid, giver_kind, giver_id), so the table itself is the index
//!   for "everything about quest X"; `session_quests_by_session` serves "everything one session
//!   or character saw".
//! - `stages`, `giver_kinds`: names for the integer codes.
//! - `ingest_failures`: every submission ingest could not read, and why.
//! - `meta`: schema version, counts, what could not be stored, and ingest's whole report (which
//!   counts the sessions it left out: no events, no quest data, beta, undated).
//!
//! Unknown values are NULL, never a default: filter levels as `max_level >= 58 OR max_level IS
//! NULL` to keep sessions whose level was not recorded. The one exception is the quest table's key,
//! which cannot hold NULL: no giver is giver_kind 0 ("none") with giver_id 0.
//!
//! Building it must not slow ingest down, so a writer thread owns the database: ingest's episode
//! pass only derives each session's rows and hands them over. The quest table needs every row
//! sorted by quest first, so it is written after the last episode, with the indexes; that work is
//! returned as a [`PendingIndex`] the caller waits for when it suits it (the pipeline, while the
//! signals run).
//!
//! Memory stays bounded: quest rows go through [`sort::RowSorter`] (at most two buffers of
//! RELATIONS_INDEX_SORT_BYTES, then runs on disk), and SQLite gets about
//! RELATIONS_INDEX_CACHE_BYTES: its page cache while rows go in, then shared among its sort threads
//! while the indexes are built. SQLite's own sort files go to the index's directory, not /tmp.

pub mod rows;
mod sort;

use crate::model::{Faction, QuestEpisode};
use anyhow::{anyhow, Context, Result};
use rows::{QuestRow, RowDeriver, Stage, Unstored, GIVER_KINDS, NO_TIME};
use rusqlite::{params, Connection, Statement};
use sort::RowSorter;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread::JoinHandle;
use std::time::Instant;

/// Bumped whenever a table or a stage's meaning changes.
pub const SCHEMA_VERSION: u32 = 1;

const SCHEMA: &str = "
CREATE TABLE stages (stage INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE giver_kinds (giver_kind INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE sessions (
    sid               INTEGER PRIMARY KEY,
    session_key       TEXT NOT NULL,
    character_id      INTEGER NOT NULL,
    character_key     TEXT NOT NULL,
    contributor_id    TEXT NOT NULL,
    session_order     INTEGER NOT NULL,
    session_name      TEXT,
    interface_version INTEGER,
    locale            TEXT,
    race_id           INTEGER,
    class_id          INTEGER,
    faction           TEXT,
    min_level         INTEGER,
    max_level         INTEGER,
    duration          REAL,
    quest_event_count INTEGER NOT NULL,
    offer_count       INTEGER NOT NULL
);
CREATE TABLE session_sources (sid INTEGER NOT NULL, submission_id TEXT NOT NULL);
CREATE TABLE session_quests (
    quest_id   INTEGER NOT NULL,
    stage      INTEGER NOT NULL,
    sid        INTEGER NOT NULL,
    giver_kind INTEGER NOT NULL,
    giver_id   INTEGER NOT NULL,
    first_ms   INTEGER,
    PRIMARY KEY (quest_id, stage, sid, giver_kind, giver_id)
) WITHOUT ROWID;
CREATE TABLE ingest_failures (submission_id TEXT NOT NULL, error TEXT NOT NULL);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// Built after the rows are in, when SQLite can sort each one in a single pass.
const INDEXES: &str = "
CREATE UNIQUE INDEX sessions_key ON sessions (session_key);
CREATE INDEX sessions_character ON sessions (character_id);
CREATE INDEX sessions_who ON sessions (faction, class_id);
CREATE INDEX sessions_level ON sessions (max_level);
CREATE INDEX session_sources_sid ON session_sources (sid);
CREATE INDEX session_sources_submission ON session_sources (submission_id);
CREATE INDEX session_quests_by_session ON session_quests (sid);
";

/// Quest rows per INSERT statement while the quest table is filled: far fewer statement
/// executions than one row each, and 6 * 256 parameters stay well under SQLite's limit.
const ROWS_PER_INSERT: usize = 256;

/// Sessions waiting for the writer at most; the episode pass blocks beyond that, so a slow disk
/// cannot make them pile up in memory.
const SESSIONS_IN_FLIGHT: usize = 1024;

/// SQLite's helper threads for sorting while it builds an index. Each sorts a buffer of up to the
/// page cache's size, so the cache is divided among them (see `Writer::finish`).
const SORT_THREADS: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct IndexOptions {
    /// Bytes of quest rows held before a sorted run is written to disk.
    pub sort_buffer_bytes: usize,
    /// SQLite's page cache, which also bounds its index sorts in memory.
    pub cache_bytes: usize,
}

/// What building the index did, for the log.
#[derive(Clone, Debug)]
pub struct IndexSummary {
    pub sessions: u32,
    pub characters: u32,
    pub quest_rows: u64,
    pub sort_runs: usize,
    pub unstored: Unstored,
    /// Seconds from the last episode to the finished file: filling the quest table, indexing.
    pub finish_seconds: f64,
}

/// One session, as the writer thread stores it.
struct SessionBatch {
    sid: u32,
    character_id: u32,
    episode: SessionRow,
    sources: Vec<String>,
    rows: Vec<QuestRow>,
}

/// The `sessions` columns of one episode, owned so they can cross to the writer thread.
struct SessionRow {
    key: String,
    character_key: String,
    contributor_id: String,
    session_order: u32,
    session_name: Option<String>,
    interface_version: Option<i64>,
    locale: Option<String>,
    race_id: Option<i64>,
    class_id: Option<i64>,
    faction: Option<&'static str>,
    min_level: Option<i64>,
    max_level: Option<i64>,
    duration: Option<f64>,
    quest_event_count: usize,
    offer_count: usize,
}

enum Message {
    Session(Box<SessionBatch>),
    Finish {
        failures: Vec<(String, String)>,
        ingest_report: String,
        generated_at: String,
        unstored: Unstored,
    },
}

/// Hands episodes to the writer thread; see the module docs.
pub struct IndexWriter {
    sender: Option<SyncSender<Message>>,
    thread: Option<JoinHandle<Result<IndexSummary>>>,
    deriver: RowDeriver,
    sessions: u32,
    characters: u32,
    /// (contributor, character key) of the last session, to give characters dense ids.
    last_character: Option<(String, String)>,
}

/// The index being finished on the writer thread.
pub struct PendingIndex {
    thread: JoinHandle<Result<IndexSummary>>,
}

impl PendingIndex {
    /// Waits for the index to be complete and in place.
    pub fn wait(self) -> Result<IndexSummary> {
        join(self.thread)
    }
}

fn join(thread: JoinHandle<Result<IndexSummary>>) -> Result<IndexSummary> {
    thread.join().map_err(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| text.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".into());
        anyhow!("the episode index writer panicked: {message}")
    })?
}

impl IndexWriter {
    /// Starts `path` afresh, as `<path>.partial` until the index is finished and renamed, so a
    /// run that fails never leaves a half-built index where a complete one is expected. The
    /// previous run's index goes first too: ingest is about to replace the episodes it describes,
    /// and a run that fails before this index is finished must not leave it next to them.
    pub fn create(path: &Path, options: IndexOptions) -> Result<IndexWriter> {
        let dir = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let partial = PathBuf::from(format!("{}.partial", path.display()));
        for stale in [path, partial.as_path()] {
            if stale.exists() {
                fs::remove_file(stale).with_context(|| format!("removing the previous {}", stale.display()))?;
            }
        }
        let connection = open(&partial, dir, options).with_context(|| format!("creating {}", partial.display()))?;
        let sorter = RowSorter::create(&dir.join("index-sort"), options.sort_buffer_bytes)?;
        let (sender, receiver) = sync_channel(SESSIONS_IN_FLIGHT);
        let writer = Writer {
            connection,
            partial,
            path: path.to_path_buf(),
            sorter,
            cache_bytes: options.cache_bytes,
            sessions: 0,
            characters: 0,
        };
        let thread = std::thread::Builder::new()
            .name("episode-index".into())
            .spawn(move || writer.run(receiver))
            .context("starting the episode index writer")?;
        Ok(IndexWriter {
            sender: Some(sender),
            thread: Some(thread),
            deriver: RowDeriver::default(),
            sessions: 0,
            characters: 0,
            last_character: None,
        })
    }

    /// Adds one episode. Episodes must come in ingest's order (contributor, character, session
    /// order) for `sid` and `character_id` to group sessions by character.
    pub fn push(&mut self, episode: &QuestEpisode) -> Result<()> {
        self.sessions += 1;
        let character = (episode.contributor_id.as_str(), episode.character_key.as_str());
        if self.last_character.as_ref().map(|(c, k)| (c.as_str(), k.as_str())) != Some(character) {
            self.characters += 1;
            self.last_character = Some((character.0.to_owned(), character.1.to_owned()));
        }
        let mut rows = Vec::new();
        self.deriver.rows(episode, self.sessions, |row| rows.push(row));
        let levels = episode.levels.iter().map(|level| level.v);
        let player = &episode.player;
        let batch = SessionBatch {
            sid: self.sessions,
            character_id: self.characters,
            episode: SessionRow {
                key: episode.key.clone(),
                character_key: episode.character_key.clone(),
                contributor_id: episode.contributor_id.clone(),
                session_order: episode.session_order,
                session_name: episode.session_name.clone(),
                interface_version: episode.interface_version,
                locale: episode.locale.clone(),
                race_id: player.race_id,
                class_id: player.class_id,
                faction: player.faction.map(faction_name),
                min_level: levels.clone().min(),
                max_level: levels.max(),
                duration: episode.duration.is_finite().then_some(episode.duration),
                quest_event_count: episode.quest_events.len(),
                offer_count: episode.offers.len(),
            },
            sources: episode.submission_ids.clone(),
            rows,
        };
        self.send(Message::Session(Box::new(batch)))
    }

    /// Hands over what only the end of ingest knows; the writer then fills the quest table,
    /// builds the indexes and moves the file into place while the caller goes on.
    pub fn finish(mut self, failures: Vec<(String, String)>, ingest_report: &serde_json::Value, generated_at: &str) -> Result<PendingIndex> {
        self.send(Message::Finish {
            failures,
            ingest_report: ingest_report.to_string(),
            generated_at: generated_at.to_owned(),
            unstored: self.deriver.unstored,
        })?;
        drop(self.sender.take());
        Ok(PendingIndex {
            thread: self.thread.take().expect("the writer runs until finish"),
        })
    }

    /// Sends to the writer; if it has stopped, its own error is the one worth reporting.
    fn send(&mut self, message: Message) -> Result<()> {
        let sender = self.sender.as_ref().expect("the writer runs until finish");
        if sender.send(message).is_ok() {
            return Ok(());
        }
        self.sender = None;
        let thread = self.thread.take().expect("the writer runs until finish");
        match join(thread) {
            Err(error) => Err(error.context("writing the episode index")),
            Ok(_) => Err(anyhow!("the episode index writer stopped before ingest finished")),
        }
    }
}

fn open(partial: &Path, dir: &Path, options: IndexOptions) -> Result<Connection> {
    let connection = Connection::open(partial)?;
    // Written once, start to finish, by this process: no journal, no fsync, no other reader.
    connection.pragma_update(None, "page_size", 16_384)?;
    connection.pragma_update(None, "journal_mode", "OFF")?;
    connection.pragma_update(None, "synchronous", "OFF")?;
    connection.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    connection.pragma_update(None, "cache_size", -((options.cache_bytes / 1024).max(1) as i64))?;
    connection.pragma_update(None, "temp_store", "FILE")?;
    // Index sorts spill gigabytes on the full archive: keep them on the index's disk, not in a /tmp
    // that may be memory. Deprecated, but the only per-run setting; bundled SQLite keeps it.
    connection.pragma_update(None, "temp_store_directory", dir.to_string_lossy())?;
    connection.pragma_update(None, "threads", SORT_THREADS as i64)?;
    connection.execute_batch(SCHEMA)?;
    for stage in Stage::ALL {
        connection.execute("INSERT INTO stages VALUES (?1, ?2)", params![stage as u8, stage.name()])?;
    }
    for (code, name) in GIVER_KINDS {
        connection.execute("INSERT INTO giver_kinds VALUES (?1, ?2)", params![code, name])?;
    }
    connection.execute_batch("BEGIN")?;
    Ok(connection)
}

/// The writer thread's state: everything that touches the database or the sort runs.
struct Writer {
    connection: Connection,
    partial: PathBuf,
    path: PathBuf,
    sorter: RowSorter,
    cache_bytes: usize,
    sessions: u32,
    characters: u32,
}

impl Writer {
    fn run(mut self, receiver: Receiver<Message>) -> Result<IndexSummary> {
        for message in receiver {
            match message {
                Message::Session(batch) => self.add(*batch)?,
                Message::Finish {
                    failures,
                    ingest_report,
                    generated_at,
                    unstored,
                } => return self.finish(&failures, &ingest_report, &generated_at, unstored),
            }
        }
        Err(anyhow!("ingest stopped before the episode index was finished"))
    }

    fn add(&mut self, batch: SessionBatch) -> Result<()> {
        let SessionBatch {
            sid,
            character_id,
            episode: e,
            sources,
            rows,
        } = batch;
        self.sessions = sid;
        self.characters = character_id;
        self.connection
            .prepare_cached("INSERT INTO sessions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)")?
            .execute(params![
                sid,
                e.key,
                character_id,
                e.character_key,
                e.contributor_id,
                e.session_order,
                e.session_name,
                e.interface_version,
                e.locale,
                e.race_id,
                e.class_id,
                e.faction,
                e.min_level,
                e.max_level,
                e.duration,
                e.quest_event_count,
                e.offer_count,
            ])?;
        let mut source = self.connection.prepare_cached("INSERT INTO session_sources VALUES (?1, ?2)")?;
        for submission_id in &sources {
            source.execute(params![sid, submission_id])?;
        }
        for row in rows {
            self.sorter.push(row)?;
        }
        Ok(())
    }

    /// Fills the quest table in key order, writes the failures and `meta`, builds the indexes
    /// and statistics, and moves the file into place.
    fn finish(self, failures: &[(String, String)], ingest_report: &str, generated_at: &str, unstored: Unstored) -> Result<IndexSummary> {
        let started = Instant::now();
        let Writer {
            connection,
            partial,
            path,
            sorter,
            cache_bytes,
            sessions,
            characters,
        } = self;
        let mut quest_rows = 0u64;
        let sort_stats = {
            let mut insert = QuestRowInsert::new(&connection)?;
            let stats = sorter.for_each_sorted(|row| {
                quest_rows += 1;
                insert.push(row)
            })?;
            insert.flush()?;
            stats
        };
        let rows_seconds = started.elapsed().as_secs_f64();
        for (submission_id, error) in failures {
            connection.execute("INSERT INTO ingest_failures VALUES (?1, ?2)", params![submission_id, error])?;
        }
        let meta = [
            ("schema_version", SCHEMA_VERSION.to_string()),
            ("generated_at", generated_at.to_owned()),
            ("sessions", sessions.to_string()),
            ("characters", characters.to_string()),
            ("quest_rows", quest_rows.to_string()),
            ("unstored.ids_out_of_range", unstored.ids_out_of_range.to_string()),
            ("unstored.times_out_of_range", unstored.times_out_of_range.to_string()),
            ("ingest_report", ingest_report.to_owned()),
        ];
        for (key, value) in meta {
            connection.execute("INSERT INTO meta VALUES (?1, ?2)", params![key, value])?;
        }
        connection.execute_batch("COMMIT")?;
        // Each sort thread, and the thread building the index, holds a buffer up to the page
        // cache's size: share the budget among them, or the sorts alone would take several times
        // it (the by-session index sorts every quest row).
        let share = cache_bytes / (SORT_THREADS + 1);
        connection.pragma_update(None, "cache_size", -((share / 1024).max(1) as i64))?;
        connection.execute_batch(INDEXES)?;
        // A sample per index is enough for the planner and takes seconds, not a full scan each.
        connection.execute_batch("PRAGMA analysis_limit = 1000; ANALYZE;")?;
        let index_seconds = started.elapsed().as_secs_f64() - rows_seconds;
        connection
            .close()
            .map_err(|(_, error)| error)
            .with_context(|| format!("closing {}", partial.display()))?;
        // Written without fsync for speed: sync once, so a crash after the rename cannot leave a
        // torn file in place.
        fs::File::open(&partial)
            .and_then(|file| file.sync_all())
            .with_context(|| format!("syncing {}", partial.display()))?;
        fs::rename(&partial, &path).with_context(|| format!("moving {} into place", path.display()))?;
        eprintln!(
            "index: quest rows {rows_seconds:.0}s ({} sort runs), indexes {index_seconds:.0}s",
            sort_stats.runs
        );
        Ok(IndexSummary {
            sessions,
            characters,
            quest_rows,
            sort_runs: sort_stats.runs,
            unstored,
            finish_seconds: started.elapsed().as_secs_f64(),
        })
    }
}

/// Inserts quest rows [`ROWS_PER_INSERT`] at a time, binding values straight into one prepared
/// statement, so filling the table costs a fraction of a statement per row.
struct QuestRowInsert<'c> {
    many: Statement<'c>,
    one: Statement<'c>,
    pending: Vec<QuestRow>,
}

impl<'c> QuestRowInsert<'c> {
    fn new(connection: &'c Connection) -> Result<QuestRowInsert<'c>> {
        let values = vec!["(?, ?, ?, ?, ?, ?)"; ROWS_PER_INSERT].join(", ");
        Ok(QuestRowInsert {
            many: connection.prepare(&format!("INSERT INTO session_quests VALUES {values}"))?,
            one: connection.prepare("INSERT INTO session_quests VALUES (?, ?, ?, ?, ?, ?)")?,
            pending: Vec::with_capacity(ROWS_PER_INSERT),
        })
    }

    fn push(&mut self, row: QuestRow) -> Result<()> {
        self.pending.push(row);
        if self.pending.len() == ROWS_PER_INSERT {
            Self::bind(&mut self.many, &self.pending)?;
            self.many.raw_execute()?;
            self.pending.clear();
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        for row in std::mem::take(&mut self.pending) {
            Self::bind(&mut self.one, &[row])?;
            self.one.raw_execute()?;
        }
        Ok(())
    }

    fn bind(statement: &mut Statement, rows: &[QuestRow]) -> Result<()> {
        for (n, row) in rows.iter().enumerate() {
            let at = n * 6;
            statement.raw_bind_parameter(at + 1, row.quest_id)?;
            statement.raw_bind_parameter(at + 2, row.stage as u8)?;
            statement.raw_bind_parameter(at + 3, row.sid)?;
            statement.raw_bind_parameter(at + 4, row.giver_kind)?;
            statement.raw_bind_parameter(at + 5, row.giver_id)?;
            statement.raw_bind_parameter(at + 6, (row.first_ms != NO_TIME).then_some(row.first_ms))?;
        }
        Ok(())
    }
}

fn faction_name(faction: Faction) -> &'static str {
    match faction {
        Faction::Alliance => "Alliance",
        Faction::Horde => "Horde",
        Faction::Neutral => "Neutral",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{GiverKind, GiverRef, QuestEventKind};
    use crate::test_support::{event, gossip, make_episode, npc};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("index-writer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn episode(contributor: &str, character: &str, events: &[(f64, QuestEventKind, i64)]) -> QuestEpisode {
        let mut episode = make_episode();
        episode.contributor_id = contributor.into();
        episode.character_key = character.into();
        episode.quest_events = events.iter().map(|&(t, kind, quest)| event(t, kind, quest, None)).collect();
        episode
    }

    /// Builds an index of `episodes` with a sort buffer of `buffer_rows` rows and opens it.
    fn build(name: &str, episodes: &[QuestEpisode], buffer_rows: usize) -> (Connection, IndexSummary, PathBuf) {
        let dir = scratch(name);
        let path = dir.join("episodes.sqlite");
        let options = IndexOptions {
            sort_buffer_bytes: buffer_rows * std::mem::size_of::<QuestRow>(),
            cache_bytes: 1 << 20,
        };
        let mut writer = IndexWriter::create(&path, options).unwrap();
        for episode in episodes {
            writer.push(episode).unwrap();
        }
        let failures = vec![("s9".to_string(), "export 1 has no matching end marker".to_string())];
        let report = serde_json::json!({ "sessions": { "kept": episodes.len() } });
        let summary = writer.finish(failures, &report, "2026-12-03T00:00:00Z").unwrap().wait().unwrap();
        assert!(!PathBuf::from(format!("{}.partial", path.display())).exists());
        assert!(!dir.join("index-sort").exists());
        (Connection::open(&path).unwrap(), summary, dir)
    }

    #[test]
    fn sessions_and_characters_get_dense_ids_in_ingest_order() {
        let episodes = [
            episode("c1", "alice", &[]),
            episode("c1", "alice", &[]),
            episode("c1", "bob", &[]),
            episode("c2", "alice", &[]),
        ];
        let (db, summary, dir) = build("dense", &episodes, 100);
        let rows: Vec<(u32, u32, String)> = db
            .prepare("SELECT sid, character_id, character_key FROM sessions ORDER BY sid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // The same character key under another contributor is another character.
        assert_eq!(
            rows,
            [(1, 1, "alice".into()), (2, 1, "alice".into()), (3, 2, "bob".into()), (4, 3, "alice".into())]
        );
        assert_eq!((summary.sessions, summary.characters), (4, 3));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_quest_row_is_stored_once_across_many_sort_runs_and_partial_batches() {
        // 40 sessions with 2 rows each, plus one offer: 81 rows, all in the final partial batch, and
        // a 7-row buffer spills a dozen runs.
        let mut episodes: Vec<QuestEpisode> = (0..40)
            .map(|n| {
                episode(
                    "c1",
                    &format!("char{n}"),
                    &[(1.0, QuestEventKind::Accepted, 9000 - n), (2.0, QuestEventKind::TurnedIn, 8922)],
                )
            })
            .collect();
        episodes[3].offers = vec![gossip(0.5, npc(230319), &[8922], &[])];
        let (db, summary, dir) = build("order", &episodes, 7);
        assert!(summary.sort_runs > 1, "a 7-row buffer spills runs");
        assert_eq!(summary.quest_rows, 81);
        let stored: Vec<(i64, i64, i64)> = db
            .prepare("SELECT quest_id, stage, sid FROM session_quests ORDER BY quest_id, stage, sid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // Every row once, after crossing the runs: session n accepted 9000 - n and turned in 8922.
        let (accepted, turned_in, offered) = (Stage::Accepted as i64, Stage::TurnedIn as i64, Stage::Offered as i64);
        let mut expected: Vec<(i64, i64, i64)> = (0..40).flat_map(|n| [(9000 - n, accepted, n + 1), (8922, turned_in, n + 1)]).collect();
        expected.push((8922, offered, 4));
        expected.sort();
        assert_eq!(stored, expected);
        let offered: (i64, String, String, i64, i64) = db
            .query_row(
                "SELECT q.sid, st.name, g.name, q.giver_id, q.first_ms FROM session_quests q
                 JOIN stages st USING (stage) JOIN giver_kinds g USING (giver_kind) WHERE q.quest_id = 8922 AND st.name = 'offered'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .unwrap();
        assert_eq!(offered, (4, "offered".into(), "npc".into(), 230319, 500));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rows_written_by_the_batched_insert_keep_every_column() {
        // 600 sessions turning in one quest, each from a different giver at a different time: two
        // full 256-row statements, then 88 single inserts. A column bound to the wrong parameter,
        // or left unbound, shows up as a wrong value.
        let kinds = [GiverKind::Npc, GiverKind::Object, GiverKind::Item];
        let episodes: Vec<QuestEpisode> = (0..600)
            .map(|n| {
                let mut episode = episode("c1", &format!("char{n}"), &[]);
                let giver = GiverRef {
                    kind: kinds[n % 3],
                    id: 1_000 + n as i64,
                };
                episode.quest_events = vec![event(n as f64 + 0.25, QuestEventKind::TurnedIn, 8922, Some(giver))];
                episode
            })
            .collect();
        let (db, summary, dir) = build("batches", &episodes, 1_000);
        assert_eq!(summary.quest_rows, 600);
        let stored: Vec<(i64, i64, i64, i64, i64, Option<i64>)> = db
            .prepare("SELECT quest_id, stage, sid, giver_kind, giver_id, first_ms FROM session_quests ORDER BY sid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // Session n (sid n + 1) turned in 8922 from giver 1000 + n of kind n % 3 at n.25 seconds.
        let expected: Vec<(i64, i64, i64, i64, i64, Option<i64>)> = (0..600)
            .map(|n: i64| (8922, Stage::TurnedIn as i64, n + 1, n % 3 + 1, 1_000 + n, Some(n * 1_000 + 250)))
            .collect();
        assert_eq!(stored, expected);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_previous_runs_index_is_gone_as_soon_as_a_new_one_starts() {
        // An index left by an earlier run describes other episodes: once ingest starts replacing
        // them, a run that fails must not leave it behind.
        let dir = scratch("stale");
        let path = dir.join("episodes.sqlite");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, b"an earlier run's index").unwrap();
        let options = IndexOptions {
            sort_buffer_bytes: 1 << 16,
            cache_bytes: 1 << 20,
        };
        let writer = IndexWriter::create(&path, options).unwrap();
        assert!(!path.exists());
        drop(writer);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_values_are_null_and_failures_and_meta_are_kept() {
        let mut unknown = episode("c1", "a", &[(f64::NAN, QuestEventKind::Accepted, 5)]);
        unknown.levels = vec![];
        unknown.player.class_id = None;
        unknown.player.faction = None;
        unknown.interface_version = None;
        let (db, _, dir) = build("nulls", &[unknown], 10);
        let session: (Option<i64>, Option<i64>, Option<String>, Option<i64>) = db
            .query_row("SELECT max_level, class_id, faction, interface_version FROM sessions", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap();
        assert_eq!(session, (None, None, None, None));
        let first_ms: Option<i64> = db.query_row("SELECT first_ms FROM session_quests", [], |row| row.get(0)).unwrap();
        assert_eq!(first_ms, None);
        let failure: (String, String) = db.query_row("SELECT * FROM ingest_failures", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(failure, ("s9".into(), "export 1 has no matching end marker".into()));
        let meta: Vec<(String, String)> = db
            .prepare("SELECT key, value FROM meta WHERE key IN ('schema_version', 'unstored.times_out_of_range', 'ingest_report') ORDER BY key")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            meta,
            [
                ("ingest_report".into(), r#"{"sessions":{"kept":1}}"#.into()),
                ("schema_version".into(), "1".into()),
                ("unstored.times_out_of_range".into(), "1".into()),
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_leftover_partial_file_from_a_failed_run_is_replaced() {
        let dir = scratch("leftover");
        let path = dir.join("episodes.sqlite");
        fs::create_dir_all(&dir).unwrap();
        fs::write(format!("{}.partial", path.display()), b"not a database").unwrap();
        let options = IndexOptions {
            sort_buffer_bytes: 1 << 16,
            cache_bytes: 1 << 20,
        };
        let writer = IndexWriter::create(&path, options).unwrap();
        writer.finish(Vec::new(), &serde_json::json!({}), "now").unwrap().wait().unwrap();
        let sessions: i64 = Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sessions, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_writer_that_fails_reports_its_own_error_to_the_episode_pass() {
        let dir = scratch("fails");
        let path = dir.join("episodes.sqlite");
        let options = IndexOptions {
            sort_buffer_bytes: std::mem::size_of::<QuestRow>(),
            cache_bytes: 1 << 20,
        };
        let mut writer = IndexWriter::create(&path, options).unwrap();
        // The sorter's directory vanishing makes the writer's first spill fail.
        fs::remove_dir_all(dir.join("index-sort")).unwrap();
        let busy = episode("c1", "a", &[(1.0, QuestEventKind::Accepted, 1), (2.0, QuestEventKind::TurnedIn, 1)]);
        let error = (0..SESSIONS_IN_FLIGHT + 2)
            .find_map(|_| writer.push(&busy).err())
            .expect("pushing fails once the writer stopped");
        let message = format!("{error:#}");
        assert!(message.contains("writing the episode index") && message.contains("run-00000.bin"), "{message}");
        let _ = fs::remove_dir_all(dir);
    }
}
