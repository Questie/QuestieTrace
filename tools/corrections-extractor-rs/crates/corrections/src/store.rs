//! What a run observed in each submission, kept between runs, so that a run observes only the
//! submissions that are new and can make its output again without the archive.
//!
//! The store is a directory with one SQLite file per observer version,
//! `observations-<layout>-<version>.sqlite3`. A file holds:
//!
//! - **`observed`**: what was observed in a submission, under the submission's name and the
//!   fingerprint it had ([`StoredSubmission::fingerprint`]).
//! - **`listing`**: every submission of the archive as it was last listed, with its fingerprint.
//!   A run without the archive reads these.
//! - **`listed`**: which archive that listing is of, and when it was made.
//!
//! An entry depends on its submission and the observer version alone
//! ([`corrections_observe::submission`]), which keeps the rules few:
//!
//! - A run uses the entry of a submission as it is listed: the one with its name and its
//!   fingerprint. A submission that left the archive, or changed, has none, and nothing else
//!   has to be observed again for it.
//! - A listing removes no entry. Reading another archive for once, a sample kept in a folder
//!   say, costs the store nothing: the entries of the first archive serve it again as they are.
//!   The price is that entries nothing lists any more stay; they are few.
//! - A submission that could not be read keeps what was said about it, for a run without the
//!   archive, and is read again by every run with it: the cause may be gone, and what read it
//!   is not part of the observer version.
//! - Another observer version has another file, and so has another layout ([`LAYOUT`]). No file
//!   is emptied for a tool that cannot read it. The file used last before the one in use is
//!   kept, so going back to its version costs nothing; any other goes when no run used it for
//!   [`KEPT_UNUSED`].
//! - One run uses a store file at a time. A second one is refused.
//!
//! [`StoredSubmission::fingerprint`]: trace_pack::source::StoredSubmission::fingerprint

use crate::lua::iso_timestamp;
use corrections_observe::submission::ObservedSubmission;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::HashSet;
use std::fs::{File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trace_pack::source::Fingerprint;

/// The layout of a store file: its tables, and how an entry is packed ([`pack`]). It is part of
/// the file's name, so a tool with another layout has files of its own and opens no other's.
/// Change it with either.
const LAYOUT: u32 = 1;

/// How many entries are written before they are committed. A run that stops loses at most that
/// many.
const ENTRIES_PER_COMMIT: usize = 256;

/// How long the file of another observer version, or layout, is kept after the last run that
/// used it, when it is not the one used last. Long enough to try several changes to an observer
/// over some days and go back to any of them; a file holds hours of reading the archive.
pub const KEPT_UNUSED: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// What the names of the files end in that SQLite keeps for a store file: the two beside it
/// while it is open, then the file itself. They are removed in this order: a file whose two
/// are gone is whole, and the two of a file that is gone would be taken for a new file's.
const SQLITE_PARTS: [&str; 3] = ["sqlite3-wal", "sqlite3-shm", "sqlite3"];

/// What the name of a store file's lock ends in. A lock is never removed: a run that had
/// opened it would hold a lock no other run can see.
const LOCK: &str = "lock";

/// zstd level of a stored entry. Measured on 600 entries of 100 KB each before compression:
/// level 3 leaves 28%, 9 leaves 25% and 19 leaves 24%, at many times the work. Compressing
/// entries together, or with a dictionary, gains under 8%: what is observed repeats little.
const COMPRESSION_LEVEL: i32 = 9;

/// What stands for the fingerprint of a submission that has none: nothing tells whether it is
/// still the one that was observed, so every run with the archive reads it again.
const NO_FINGERPRINT: Fingerprint = [0; 32];

/// The entry of each submission as it is listed.
const LISTED_ENTRIES: &str = "listing JOIN observed ON observed.name = listing.name AND observed.fingerprint = listing.fingerprint";

/// A store open for one run.
pub struct Store {
    path: PathBuf,
    connection: Connection,
    /// Entries written since the last commit.
    uncommitted: usize,
    /// Held for as long as the store is open: another run cannot take it.
    _lock: File,
}

/// The archive a store's listing is of.
#[derive(Debug, PartialEq)]
pub struct LastListing {
    /// The archive as the run that listed it names it.
    pub archive: String,
    /// When it was listed, in milliseconds since the Unix epoch.
    pub at_unix_millis: i64,
}

/// What a store's directory holds of other observer versions and layouts.
#[derive(Debug, Default, PartialEq)]
pub struct OtherVersions {
    /// The files removed, by name: not the one used last, and no run used them for
    /// [`KEPT_UNUSED`].
    pub removed: Vec<String>,
    /// How many are kept.
    pub kept: usize,
    /// The size of those, in bytes.
    pub kept_bytes: u64,
}

/// The names of the listed submissions that have an entry, and of those to read again. Both
/// are asked at the start of every run with the archive, and neither reads an entry: the
/// first is answered from the names the entries are kept under, the second from an index of
/// the few it is true for.
fn observed_query() -> String {
    format!("SELECT listing.name FROM {LISTED_ENTRIES}")
}

fn to_read_again_query() -> String {
    format!("SELECT listing.name FROM {LISTED_ENTRIES} WHERE observed.read_again")
}

/// What an entry holds: the submission's observations as bytes, compressed.
pub fn pack(observed: &ObservedSubmission) -> Result<Vec<u8>, String> {
    zstd::stream::encode_all(&observed.to_bytes()[..], COMPRESSION_LEVEL).map_err(|error| format!("compressing observations: {error}"))
}

/// The observations [`pack`] wrote.
pub fn unpack(entry: &[u8]) -> Result<ObservedSubmission, String> {
    let bytes = zstd::stream::decode_all(entry).map_err(|error| format!("decompressing observations: {error}"))?;
    ObservedSubmission::from_bytes(&bytes).map_err(|error| format!("{error:#}"))
}

fn failed(path: &Path, what: &str, error: impl std::fmt::Display) -> String {
    format!("The observation store {}: {what}: {error}", path.display())
}

/// Takes the lock of the store file `path`, held for as long as the file returned is open.
/// None when a run holds it.
fn lock(path: &Path) -> Result<Option<File>, String> {
    let wrong = |error: std::io::Error| failed(path, "cannot be locked", error);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension(LOCK))
        .map_err(wrong)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        // A disk that cannot lock, say: not another run.
        Err(TryLockError::Error(error)) => Err(wrong(error)),
    }
}

impl Store {
    /// Opens the store of observer `version` under `directory`, creating either.
    pub fn open(directory: &Path, version: &str) -> Result<Store, String> {
        std::fs::create_dir_all(directory).map_err(|error| format!("The observation store {} cannot be made: {error}", directory.display()))?;
        let path = directory.join(format!("observations-{LAYOUT}-{version}.sqlite3"));
        let lock = lock(&path)?.ok_or_else(|| {
            format!(
                "The observation store {} is in use by another run. Wait for it, or give this run another --store.",
                path.display()
            )
        })?;
        // Written to, which makes now the time the store file was last used: see
        // `remove_unused`. Setting the time itself is only for the owner of a file.
        let now = iso_timestamp(unix_millis(SystemTime::now()));
        let marked = lock
            .set_len(0)
            .and_then(|()| (&lock).write_all(format!("Last used by a run at {now}.\n").as_bytes()));
        marked.map_err(|error| failed(&path, "cannot be marked as used", error))?;
        let connection = Connection::open(&path).map_err(|error| failed(&path, "cannot be opened", error))?;
        let store = Store {
            path,
            connection,
            uncommitted: 0,
            _lock: lock,
        };
        store.prepare()?;
        Ok(store)
    }

    fn prepare(&self) -> Result<(), String> {
        let wrong = |error| failed(&self.path, "cannot be prepared", error);
        // Readers of the same file go on while entries are written.
        self.connection.pragma_update(None, "journal_mode", "WAL").map_err(wrong)?;
        // A crash of the machine may lose the last commits, never break the file.
        self.connection.pragma_update(None, "synchronous", "NORMAL").map_err(wrong)?;
        self.connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS observed (
                     name TEXT NOT NULL,
                     fingerprint BLOB NOT NULL,
                     read_again INTEGER NOT NULL,
                     observation BLOB NOT NULL,
                     PRIMARY KEY (name, fingerprint)
                 );
                 CREATE INDEX IF NOT EXISTS observed_to_read_again ON observed (name, fingerprint) WHERE read_again;
                 CREATE TABLE IF NOT EXISTS listing (name TEXT PRIMARY KEY, fingerprint BLOB NOT NULL) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS listed (archive TEXT NOT NULL, at_unix_millis INTEGER NOT NULL);",
            )
            .map_err(wrong)
    }

    /// The file this store is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records `archive` as it is listed now: every submission's name and fingerprint, also
    /// those a sample leaves out. No entry is removed: one whose submission is gone from the
    /// listing, or has another fingerprint in it, is no longer used.
    pub fn record_listing<'n>(&mut self, archive: &str, listing: impl Iterator<Item = (&'n str, Option<Fingerprint>)>) -> Result<(), String> {
        let path = self.path.clone();
        let wrong = |error| failed(&path, "its listing cannot be written", error);
        self.commit()?;
        // In the order of the names, which is the table's: rows that arrive in it fill its
        // pages, where newest first, as a run lists them, leaves the pages half empty.
        let mut listing: Vec<(&str, Option<Fingerprint>)> = listing.collect();
        listing.sort_unstable_by_key(|(name, _)| *name);
        let now = unix_millis(SystemTime::now());
        let transaction = self.connection.transaction().map_err(wrong)?;
        transaction.execute("DELETE FROM listed", []).map_err(wrong)?;
        transaction
            .execute("INSERT INTO listed (archive, at_unix_millis) VALUES (?1, ?2)", params![archive, now])
            .map_err(wrong)?;
        transaction.execute("DELETE FROM listing", []).map_err(wrong)?;
        {
            let mut insert = transaction.prepare("INSERT INTO listing (name, fingerprint) VALUES (?1, ?2)").map_err(wrong)?;
            for (name, fingerprint) in listing {
                insert.execute(params![name, fingerprint.unwrap_or(NO_FINGERPRINT).as_slice()]).map_err(wrong)?;
            }
        }
        transaction.commit().map_err(wrong)
    }

    /// Which archive the last listing is of, and when it was made. None before the first.
    pub fn last_listing(&self) -> Result<Option<LastListing>, String> {
        self.connection
            .query_row("SELECT archive, at_unix_millis FROM listed", [], |row| {
                Ok(LastListing {
                    archive: row.get(0)?,
                    at_unix_millis: row.get(1)?,
                })
            })
            .optional()
            .map_err(|error| failed(&self.path, "cannot be read", error))
    }

    /// The submissions of the last listing, newest first. Empty before the first listing.
    pub fn listed(&self) -> Result<Vec<String>, String> {
        self.names("SELECT name FROM listing ORDER BY name DESC")
    }

    /// The submissions of the last listing that have an entry.
    pub fn observed(&self) -> Result<HashSet<String>, String> {
        Ok(self.names(&observed_query())?.into_iter().collect())
    }

    /// Those of them a run with the archive reads again: see [`Self::put`].
    pub fn to_read_again(&self) -> Result<HashSet<String>, String> {
        Ok(self.names(&to_read_again_query())?.into_iter().collect())
    }

    fn names(&self, query: &str) -> Result<Vec<String>, String> {
        let wrong = |error| failed(&self.path, "cannot be read", error);
        let mut statement = self.connection.prepare(query).map_err(wrong)?;
        let names = statement.query_map([], |row| row.get(0)).map_err(wrong)?;
        names.collect::<Result<Vec<String>, _>>().map_err(wrong)
    }

    /// Keeps `entry` ([`pack`]) as what was observed in submission `name` when it had this
    /// fingerprint, in place of the entry it had under both. `unreadable` says the submission
    /// could not be read: a run with the archive then reads it again, as it does one without a
    /// fingerprint. Written with the next commit: see [`Self::commit`].
    pub fn put(&mut self, name: &str, fingerprint: Option<Fingerprint>, unreadable: bool, entry: &[u8]) -> Result<(), String> {
        let read_again = unreadable || fingerprint.is_none();
        let path = self.path.clone();
        let wrong = |error| failed(&path, "an entry cannot be written", error);
        // Asked of the connection, which knows also after a write that failed.
        if self.connection.is_autocommit() {
            self.connection.execute_batch("BEGIN").map_err(wrong)?;
        }
        self.connection
            .prepare_cached("INSERT OR REPLACE INTO observed (name, fingerprint, read_again, observation) VALUES (?1, ?2, ?3, ?4)")
            .and_then(|mut insert| insert.execute(params![name, fingerprint.unwrap_or(NO_FINGERPRINT).as_slice(), read_again, entry]))
            .map_err(wrong)?;
        self.uncommitted += 1;
        if self.uncommitted >= ENTRIES_PER_COMMIT {
            self.commit()?;
        }
        Ok(())
    }

    /// Writes the entries [`Self::put`] was given since the last commit.
    pub fn commit(&mut self) -> Result<(), String> {
        if !self.connection.is_autocommit() {
            self.connection
                .execute_batch("COMMIT")
                .map_err(|error| failed(&self.path, "entries cannot be written", error))?;
        }
        self.uncommitted = 0;
        Ok(())
    }

    /// A reader of this store's entries: see [`Reader::open`].
    pub fn reader(&self) -> Result<Reader, String> {
        Reader::open(&self.path)
    }

    /// Removes the files of other observer versions and layouts that are of no more use, and
    /// says what is left of them. The one used last is of use, however long ago that was: it
    /// is the one to go back to. Any other is while a run used it in the last [`KEPT_UNUSED`].
    pub fn remove_unused(&self) -> Result<OtherVersions, String> {
        let directory = self.path.parent().expect("a store file is in its directory");
        let wrong = |error| format!("The observation store {} cannot be tidied: {error}", directory.display());
        let mut files = Vec::new();
        for entry in std::fs::read_dir(directory).map_err(wrong)? {
            let path = entry.map_err(wrong)?.path();
            if path != self.path && is_store_file(&path) {
                let (last_used, bytes) = last_used(&path).map_err(wrong)?;
                files.push((last_used, bytes, path));
            }
        }
        // The one used last first.
        files.sort_by_key(|(last_used, ..)| std::cmp::Reverse(*last_used));
        let now = SystemTime::now();
        let mut others = OtherVersions::default();
        for (index, (_, bytes, path)) in files.into_iter().enumerate() {
            if index > 0 && remove_if_unused(&path, now).map_err(wrong)? {
                others.removed.push(path.file_name().expect("a store file").to_string_lossy().into_owned());
            } else {
                others.kept += 1;
                others.kept_bytes += bytes;
            }
        }
        others.removed.sort();
        Ok(others)
    }
}

/// When the store file `path` was last used, and how many bytes it takes: the newest time any
/// of its parts was written, and the size of them all.
fn last_used(path: &Path) -> std::io::Result<(SystemTime, u64)> {
    let (mut last_used, mut bytes) = (UNIX_EPOCH, 0);
    for part in SQLITE_PARTS.iter().chain([&LOCK]) {
        match std::fs::metadata(path.with_extension(part)) {
            Ok(part) => {
                last_used = last_used.max(part.modified()?);
                bytes += part.len();
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok((last_used, bytes))
}

/// Removes the store file `path` when no run has it open and none used it for [`KEPT_UNUSED`]
/// before `now`. Says whether it did.
fn remove_if_unused(path: &Path, now: SystemTime) -> std::io::Result<bool> {
    // A time ahead of the clock is no reason to remove anything.
    let (last_used, _) = last_used(path)?;
    if !now.duration_since(last_used).is_ok_and(|unused_for| unused_for > KEPT_UNUSED) {
        return Ok(false);
    }
    // Its lock is held while it goes, so that no run opens it meanwhile, and a run that has it
    // open keeps it.
    let Some(_held) = lock(path).map_err(std::io::Error::other)? else {
        return Ok(false);
    };
    for part in SQLITE_PARTS {
        match std::fs::remove_file(path.with_extension(part)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(true)
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map(|since| since.as_millis() as i64).unwrap_or_default()
}

impl Drop for Store {
    fn drop(&mut self) {
        // A run that fails keeps what it observed until then.
        let _ = self.commit();
    }
}

/// Whether `path` is a store file, of any layout and observer version:
/// `observations-<layout>-<16 hex digits>.sqlite3`. The store touches no other file.
fn is_store_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let layout_and_version = name.and_then(|name| name.strip_prefix("observations-")?.strip_suffix(".sqlite3")?.split_once('-'));
    layout_and_version.is_some_and(|(layout, version)| {
        !layout.is_empty() && layout.bytes().all(|byte| byte.is_ascii_digit()) && version.len() == 16 && version.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Reads the entries of a store.
pub struct Reader {
    path: PathBuf,
    connection: Connection,
}

impl Reader {
    /// A reader of the entries of the store file `path` ([`Store::path`]), for a thread of its
    /// own. It reads what is committed.
    pub fn open(path: &Path) -> Result<Reader, String> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(path, flags).map_err(|error| failed(path, "cannot be opened to read", error))?;
        Ok(Reader {
            path: path.to_owned(),
            connection,
        })
    }

    /// What was observed in submission `name` as it is listed. None when it has no entry.
    pub fn get(&self, name: &str) -> Result<Option<ObservedSubmission>, String> {
        let wrong = |error| failed(&self.path, "cannot be read", error);
        let entry: Option<Vec<u8>> = self
            .connection
            .prepare_cached(&format!("SELECT observed.observation FROM {LISTED_ENTRIES} WHERE listing.name = ?1"))
            .and_then(|mut select| select.query_row(params![name], |row| row.get(0)).optional())
            .map_err(wrong)?;
        entry
            .map(|entry| unpack(&entry).map_err(|error| failed(&self.path, &format!("the entry of {name} cannot be read"), error)))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use corrections_observe::submission::ObservedSession;

    const OLD: &str = "2026-10/2026-10-01_000000Z_old.json";
    const NEW: &str = "2026-10/2026-10-02_000000Z_new.json";
    const ARCHIVE: &str = "the archive";
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// What was observed in a submission of `exports` exports and no sessions.
    fn observed(exports: usize) -> ObservedSubmission {
        ObservedSubmission {
            export_count: exports,
            dropped_exports: vec![format!("export {exports}: broken")],
            error: None,
            sessions: vec![ObservedSession {
                key: None,
                repeated: false,
                staged: None,
            }],
        }
    }

    fn fingerprint(byte: u8) -> Option<Fingerprint> {
        Some([byte; 32])
    }

    /// Writes an entry and commits it, so that a reader sees it.
    fn put(store: &mut Store, name: &str, fingerprint: Option<Fingerprint>, exports: usize) {
        store.put(name, fingerprint, false, &pack(&observed(exports)).unwrap()).unwrap();
        store.commit().unwrap();
    }

    fn exports_of(store: &Store, name: &str) -> Option<usize> {
        store.reader().unwrap().get(name).unwrap().map(|observed| observed.export_count)
    }

    fn sorted(names: HashSet<String>) -> Vec<String> {
        let mut names: Vec<String> = names.into_iter().collect();
        names.sort();
        names
    }

    /// A store of observer `version` that a run listed the archive in and observed [`OLD`] for.
    fn used_store(directory: &TempDir, version: &str) -> Store {
        let mut store = Store::open(&directory.0, version).unwrap();
        store.record_listing(ARCHIVE, [(OLD, fingerprint(1))].into_iter()).unwrap();
        put(&mut store, OLD, fingerprint(1), 1);
        store
    }

    /// The store file of observer `version` in `directory`.
    fn file_of(directory: &TempDir, version: &str) -> PathBuf {
        directory.0.join(format!("observations-{LAYOUT}-{version}.sqlite3"))
    }

    /// Makes every part of the store file `file` one that was last written at `time`.
    fn set_written(file: &Path, time: SystemTime) {
        for part in SQLITE_PARTS.iter().chain([&LOCK]).map(|part| file.with_extension(part)) {
            if part.exists() {
                File::options().write(true).open(part).unwrap().set_modified(time).unwrap();
            }
        }
    }

    fn days_ago(days: u32) -> SystemTime {
        SystemTime::now() - days * DAY
    }

    fn unix_millis_now() -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
    }

    #[test]
    fn an_entry_and_the_listing_are_read_back_by_another_run() {
        let directory = TempDir::new("store-kept");
        let before = unix_millis_now();
        {
            let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
            assert_eq!((store.listed().unwrap().len(), store.last_listing().unwrap()), (0, None));
            store
                .record_listing(ARCHIVE, [(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter())
                .unwrap();
            store.put(NEW, fingerprint(2), false, &pack(&observed(3)).unwrap()).unwrap();
            // Dropped without a commit: what a failed run leaves.
        }
        let store = Store::open(&directory.0, "00000000000000aa").unwrap();
        assert_eq!(store.listed().unwrap(), [NEW, OLD]);
        let listing = store.last_listing().unwrap().expect("the archive was listed");
        assert_eq!(listing.archive, ARCHIVE);
        assert!((before..=unix_millis_now()).contains(&listing.at_unix_millis), "{listing:?}");
        assert_eq!(sorted(store.observed().unwrap()), [NEW]);
        let read = store.reader().unwrap().get(NEW).unwrap().expect("its entry");
        assert_eq!(
            (read.export_count, read.dropped_exports, read.sessions.len()),
            (3, vec!["export 3: broken".to_owned()], 1)
        );
        assert_eq!(exports_of(&store, OLD), None);
    }

    #[test]
    fn an_entry_serves_the_submission_it_was_observed_from_and_no_other() {
        let directory = TempDir::new("store-listing");
        let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
        store
            .record_listing(ARCHIVE, [(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter())
            .unwrap();
        put(&mut store, OLD, fingerprint(1), 1);
        put(&mut store, NEW, fingerprint(2), 2);
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);

        // The newer submission is another one now, under its name: it is yet to be observed.
        store
            .record_listing(ARCHIVE, [(OLD, fingerprint(1)), (NEW, fingerprint(9))].into_iter())
            .unwrap();
        assert_eq!(sorted(store.observed().unwrap()), [OLD]);
        assert_eq!(exports_of(&store, NEW), None);
        put(&mut store, NEW, fingerprint(9), 9);
        assert_eq!(exports_of(&store, NEW), Some(9));

        // Another archive for once, without the older submission.
        store.record_listing("a sample of it", [(NEW, fingerprint(9))].into_iter()).unwrap();
        assert_eq!(
            (store.listed().unwrap(), sorted(store.observed().unwrap())),
            (vec![NEW.to_owned()], vec![NEW.to_owned()])
        );
        assert_eq!(exports_of(&store, OLD), None);
        assert_eq!(store.last_listing().unwrap().expect("listed twice").archive, "a sample of it");

        // The first archive again: what was observed of it serves as it is.
        store
            .record_listing(ARCHIVE, [(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter())
            .unwrap();
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);
        assert_eq!((exports_of(&store, OLD), exports_of(&store, NEW)), (Some(1), Some(2)));
    }

    #[test]
    fn a_submission_to_read_again_or_without_a_fingerprint_is_read_again() {
        let directory = TempDir::new("store-again");
        let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
        store.record_listing(ARCHIVE, [(OLD, None), (NEW, fingerprint(2))].into_iter()).unwrap();
        put(&mut store, OLD, None, 1);
        store.put(NEW, fingerprint(2), true, &pack(&observed(0)).unwrap()).unwrap();
        store.commit().unwrap();

        // Both have an entry, which a run without the archive reads, and both are read again
        // by a run with it.
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);
        assert_eq!(sorted(store.to_read_again().unwrap()), [OLD, NEW]);
        assert_eq!((exports_of(&store, OLD), exports_of(&store, NEW)), (Some(1), Some(0)));

        // Read now, the newer one's entry replaces the one that was to be read again.
        put(&mut store, NEW, fingerprint(2), 2);
        assert_eq!(sorted(store.to_read_again().unwrap()), [OLD]);
        assert_eq!(exports_of(&store, NEW), Some(2));
    }

    /// A store of the whole archive holds 13 GB of entries: a question asked at the start of
    /// every run that read through them would cost minutes of disk.
    #[test]
    fn what_a_run_asks_at_its_start_reads_no_entry() {
        let directory = TempDir::new("store-plans");
        let store = used_store(&directory, "00000000000000aa");
        // The first from the names alone. The second from the index of the entries to read
        // again, which then looks at those few.
        let read_from = [
            (observed_query(), "observed USING COVERING INDEX"),
            (to_read_again_query(), "observed USING INDEX observed_to_read_again"),
        ];
        for (query, index) in read_from {
            let mut explained = store.connection.prepare(&format!("EXPLAIN QUERY PLAN {query}")).unwrap();
            let steps: Vec<String> = explained.query_map([], |row| row.get(3)).unwrap().map(Result::unwrap).collect();
            let of_entries: Vec<&String> = steps.iter().filter(|step| step.contains("observed")).collect();
            assert!(
                !of_entries.is_empty() && of_entries.iter().all(|step| step.contains(index)),
                "{query}: {steps:?}"
            );
        }
    }

    #[test]
    fn each_observer_version_has_entries_of_its_own() {
        let directory = TempDir::new("store-versions");
        for (index, version) in ["00000000000000aa", "00000000000000bb"].iter().enumerate() {
            let mut store = Store::open(&directory.0, version).unwrap();
            // What another version listed and observed is not this one's.
            assert_eq!((store.listed().unwrap().len(), store.observed().unwrap().len()), (0, 0), "{version}");
            store.record_listing(ARCHIVE, [(OLD, fingerprint(1))].into_iter()).unwrap();
            put(&mut store, OLD, fingerprint(1), index + 1);
        }
        // Back on the first, its entries are as they were.
        let store = Store::open(&directory.0, "00000000000000aa").unwrap();
        assert_eq!(exports_of(&store, OLD), Some(1));
    }

    #[test]
    fn the_file_used_last_is_kept_and_any_other_goes_once_no_run_used_it_for_two_weeks() {
        let directory = TempDir::new("store-unused");
        let [month_old, fortnight_old, two_weeks_young, days_old, current] = ["aa", "bb", "cc", "dd", "ee"].map(|end| format!("00000000000000{end}"));
        // Files the store did not make are not its to remove, however old.
        let foreign = [
            "observations-notes.sqlite3",
            "observations-1-abc.sqlite3",
            "observations-1-my-own-backup-zz.sqlite3",
            "observations-backup-00000000000000ff.sqlite3",
            "manifest.json",
        ]
        .map(|name| directory.0.join(name));
        for path in &foreign {
            std::fs::write(path, b"another tool's").unwrap();
            set_written(path, days_ago(30));
        }
        let others = [(&month_old, 30), (&fortnight_old, 15), (&two_weeks_young, 13), (&days_old, 5)];
        for (version, days) in others {
            drop(used_store(&directory, version));
            // What SQLite keeps beside a file while a run has it open, left by a run that was
            // killed.
            for part in &SQLITE_PARTS[..2] {
                std::fs::write(file_of(&directory, version).with_extension(part), b"left behind").unwrap();
            }
            set_written(&file_of(&directory, version), days_ago(days));
        }
        let name = |version: &String| file_of(&directory, version).file_name().unwrap().to_string_lossy().into_owned();
        let size = |version: &String| -> u64 {
            let parts = std::fs::read_dir(&directory.0).unwrap().map(|entry| entry.unwrap());
            let its_own = parts.filter(|entry| entry.file_name().to_string_lossy().contains(version.as_str()));
            its_own.map(|entry| entry.metadata().unwrap().len()).sum()
        };
        let store = used_store(&directory, &current);

        // The two no run used for two weeks go. The one used last stays, and so does the one
        // used 13 days ago.
        let kept_bytes = size(&two_weeks_young) + size(&days_old);
        assert!(size(&days_old) > 0);
        assert_eq!(
            store.remove_unused().unwrap(),
            OtherVersions {
                removed: vec![name(&month_old), name(&fortnight_old)],
                kept: 2,
                kept_bytes
            }
        );
        for version in [&month_old, &fortnight_old] {
            let file = file_of(&directory, version);
            assert!(SQLITE_PARTS.iter().all(|part| !file.with_extension(part).exists()), "{version}");
            // Its lock stays: a run that had just opened it would hold a lock none can see.
            assert!(file.with_extension(LOCK).exists(), "{version}");
        }

        // The one used last stays however long ago that was: it is the one to go back to.
        set_written(&file_of(&directory, &two_weeks_young), days_ago(40));
        set_written(&file_of(&directory, &days_old), days_ago(30));
        assert_eq!(store.remove_unused().unwrap().removed, [name(&two_weeks_young)]);
        set_written(&file_of(&directory, &days_old), days_ago(400));
        assert_eq!(store.remove_unused().unwrap().removed, Vec::<String>::new());

        assert!(foreign.iter().all(|path| path.exists()));
        // Back on the version that was kept, what it observed is still there.
        drop(store);
        assert_eq!(exports_of(&Store::open(&directory.0, &days_old).unwrap(), OLD), Some(1));
    }

    #[test]
    fn a_file_a_run_used_lately_or_has_open_is_kept() {
        let directory = TempDir::new("store-in-use");
        let [other, used_last, current] = ["00000000000000aa", "00000000000000bb", "00000000000000cc"];
        let (file, newer) = (file_of(&directory, other), file_of(&directory, used_last));
        drop(used_store(&directory, other));
        // Another one was used after it, so that it is not kept for being the one used last.
        drop(used_store(&directory, used_last));
        let store = Store::open(&directory.0, current).unwrap();
        let removed = || store.remove_unused().unwrap().removed.len();

        // Opening it is using it: a run without the archive writes nothing else to it.
        set_written(&file, days_ago(15));
        drop(Store::open(&directory.0, other).unwrap());
        set_written(&newer, SystemTime::now());
        assert_eq!(removed(), 0);

        // A run that has it open keeps it, whatever the times say.
        let open = Store::open(&directory.0, other).unwrap();
        set_written(&file, days_ago(15));
        assert_eq!(removed(), 0);
        assert_eq!(exports_of(&open, OLD), Some(1));
        drop(open);

        // A time ahead of the clock is no reason to remove it either.
        set_written(&file, SystemTime::now() + 15 * DAY);
        set_written(&newer, SystemTime::now() + 30 * DAY);
        assert_eq!(removed(), 0);

        set_written(&file, days_ago(15));
        set_written(&newer, SystemTime::now());
        assert_eq!(removed(), 1);
        assert!(!file.exists());
    }

    #[test]
    fn a_file_of_another_layout_is_left_as_it_is_and_goes_like_another_version() {
        let directory = TempDir::new("store-layout");
        let version = "00000000000000aa";
        let other_layout = directory.0.join(format!("observations-{}-{version}.sqlite3", LAYOUT + 1));
        std::fs::write(&other_layout, b"what a tool with another layout keeps").unwrap();

        // This layout's file is another one, which starts empty.
        let store = used_store(&directory, version);
        assert_eq!(store.path(), file_of(&directory, version));
        assert_eq!(exports_of(&store, OLD), Some(1));
        assert_eq!(std::fs::read(&other_layout).unwrap(), b"what a tool with another layout keeps");
        assert_eq!((store.remove_unused().unwrap().kept, other_layout.exists()), (1, true));

        // Unused for two weeks, and another version was used since.
        set_written(&other_layout, days_ago(15));
        drop(used_store(&directory, "00000000000000bb"));
        let removed = store.remove_unused().unwrap().removed;
        assert_eq!(removed, [other_layout.file_name().unwrap().to_string_lossy()]);
        assert!(!other_layout.exists());
    }

    #[test]
    fn a_store_another_run_has_open_is_refused() {
        let directory = TempDir::new("store-locked");
        let first = Store::open(&directory.0, "00000000000000aa").unwrap();
        let error = Store::open(&directory.0, "00000000000000aa").err().expect("it is in use");
        assert!(error.contains("is in use by another run"), "{error}");
        // Another version's file is another store.
        Store::open(&directory.0, "00000000000000bb").unwrap();
        drop(first);
        Store::open(&directory.0, "00000000000000aa").unwrap();
    }

    #[test]
    fn an_entry_that_is_not_what_was_written_is_an_error_that_names_it() {
        let directory = TempDir::new("store-damaged");
        let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
        store.record_listing(ARCHIVE, [(OLD, fingerprint(1))].into_iter()).unwrap();
        store.put(OLD, fingerprint(1), false, b"not an entry").unwrap();
        store.commit().unwrap();
        let error = store.reader().unwrap().get(OLD).err().expect("the entry is damaged");
        let file = file_of(&directory, "00000000000000aa");
        assert!(error.contains(OLD) && error.contains(&file.to_string_lossy().into_owned()), "{error}");
    }
}
