//! What a run observed in each submission, kept between runs, so that a run observes only the
//! submissions that are new and can make its output again without the archive.
//!
//! The store is a directory with one SQLite file per observer version,
//! `observations-<version>.sqlite3`. It holds two things:
//!
//! - **`observed`**: what was observed in a submission, under the submission's name and the
//!   fingerprint it had ([`StoredSubmission::fingerprint`]).
//! - **`listing`**: every submission of the archive as it was last listed, with its fingerprint.
//!   A run without the archive reads these.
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
//!   archive, and is read again by every run with it: the cause may have been the download.
//! - Another observer version has another file. The file of the version used before is kept, so
//!   going back to it costs nothing; older ones are removed.
//! - One run uses a store at a time. A second one is refused.
//!
//! [`StoredSubmission::fingerprint`]: trace_pack::source::StoredSubmission::fingerprint

use corrections_observe::submission::ObservedSubmission;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use trace_pack::source::Fingerprint;

/// The layout of a store file, kept in its `user_version`. A file with another one is emptied:
/// what it holds can be observed again.
const FORMAT: i64 = 1;

/// How many entries are written before they are committed. A run that stops loses at most that
/// many.
const ENTRIES_PER_COMMIT: usize = 256;

/// How many versions' files a store keeps: the one in use and the one used before it.
const VERSIONS_KEPT: usize = 2;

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

impl Store {
    /// Opens the store of observer `version` under `directory`, creating either.
    pub fn open(directory: &Path, version: &str) -> Result<Store, String> {
        std::fs::create_dir_all(directory).map_err(|error| format!("The observation store {} cannot be made: {error}", directory.display()))?;
        let path = directory.join(format!("observations-{version}.sqlite3"));
        let lock_path = path.with_extension("lock");
        let lock = File::create(&lock_path).map_err(|error| failed(&lock_path, "cannot be locked", error))?;
        if lock.try_lock().is_err() {
            return Err(format!(
                "The observation store {} is in use by another run. Wait for it, or give this run another --store.",
                path.display()
            ));
        }
        let connection = Connection::open(&path).map_err(|error| failed(&path, "cannot be opened", error))?;
        let mut store = Store {
            path,
            connection,
            uncommitted: 0,
            _lock: lock,
        };
        store.prepare()?;
        Ok(store)
    }

    fn prepare(&mut self) -> Result<(), String> {
        let wrong = |error| failed(&self.path, "cannot be prepared", error);
        // Readers of the same file go on while entries are written.
        self.connection.pragma_update(None, "journal_mode", "WAL").map_err(wrong)?;
        // A crash of the machine may lose the last commits, never break the file.
        self.connection.pragma_update(None, "synchronous", "NORMAL").map_err(wrong)?;
        let format: i64 = self.connection.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(wrong)?;
        if format != FORMAT {
            self.connection
                .execute_batch(
                    "DROP TABLE IF EXISTS observed;
                     DROP TABLE IF EXISTS listing;
                     CREATE TABLE observed (
                         name TEXT NOT NULL,
                         fingerprint BLOB NOT NULL,
                         read_again INTEGER NOT NULL,
                         observation BLOB NOT NULL,
                         PRIMARY KEY (name, fingerprint)
                     );
                     CREATE TABLE listing (name TEXT PRIMARY KEY, fingerprint BLOB NOT NULL) WITHOUT ROWID;",
                )
                .map_err(wrong)?;
            self.connection.pragma_update(None, "user_version", FORMAT).map_err(wrong)?;
        }
        Ok(())
    }

    /// The file this store is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records the archive as it is listed now: every submission's name and fingerprint, also
    /// those a sample leaves out. No entry is removed: one whose submission is gone from the
    /// listing, or has another fingerprint in it, is no longer used.
    pub fn record_listing<'n>(&mut self, listing: impl Iterator<Item = (&'n str, Option<Fingerprint>)>) -> Result<(), String> {
        let path = self.path.clone();
        let wrong = |error| failed(&path, "its listing cannot be written", error);
        self.commit()?;
        let transaction = self.connection.transaction().map_err(wrong)?;
        transaction.execute("DELETE FROM listing", []).map_err(wrong)?;
        {
            let mut insert = transaction.prepare("INSERT INTO listing (name, fingerprint) VALUES (?1, ?2)").map_err(wrong)?;
            for (name, fingerprint) in listing {
                insert.execute(params![name, fingerprint.unwrap_or(NO_FINGERPRINT).as_slice()]).map_err(wrong)?;
            }
        }
        transaction.commit().map_err(wrong)
    }

    /// The submissions of the last listing, newest first. Empty before the first listing.
    pub fn listed(&self) -> Result<Vec<String>, String> {
        self.names("SELECT name FROM listing ORDER BY name DESC")
    }

    /// The submissions of the last listing that have an entry.
    pub fn observed(&self) -> Result<HashSet<String>, String> {
        Ok(self.names(&format!("SELECT listing.name FROM {LISTED_ENTRIES}"))?.into_iter().collect())
    }

    /// Those of them a run with the archive reads again: see [`Self::put`].
    pub fn to_read_again(&self) -> Result<HashSet<String>, String> {
        let query = format!("SELECT listing.name FROM {LISTED_ENTRIES} WHERE observed.read_again");
        Ok(self.names(&query)?.into_iter().collect())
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
        if self.uncommitted == 0 {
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
        if self.uncommitted > 0 {
            self.connection
                .execute_batch("COMMIT")
                .map_err(|error| failed(&self.path, "entries cannot be written", error))?;
            self.uncommitted = 0;
        }
        Ok(())
    }

    /// A reader of this store's entries: see [`Reader::open`].
    pub fn reader(&self) -> Result<Reader, String> {
        Reader::open(&self.path)
    }

    /// Removes the files of observer versions other than this one and the one used last before
    /// it. Returns the versions removed.
    pub fn remove_old_versions(&self) -> Result<Vec<String>, String> {
        let directory = self.path.parent().expect("a store file is in its directory");
        let wrong = |error| format!("The observation store {} cannot be tidied: {error}", directory.display());
        let mut others = Vec::new();
        for entry in std::fs::read_dir(directory).map_err(wrong)? {
            let path = entry.map_err(wrong)?.path();
            if path != self.path && version_of(&path).is_some() {
                let written = std::fs::metadata(&path).and_then(|file| file.modified()).map_err(wrong)?;
                others.push((written, path));
            }
        }
        // The newest of the others is the one used last.
        others.sort();
        others.reverse();
        let mut removed = Vec::new();
        for (_, path) in others.into_iter().skip(VERSIONS_KEPT - 1) {
            let version = version_of(&path).expect("checked above");
            for extension in ["sqlite3", "sqlite3-wal", "sqlite3-shm", "lock"] {
                match std::fs::remove_file(path.with_extension(extension)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(wrong(error)),
                    _ => {}
                }
            }
            removed.push(version);
        }
        Ok(removed)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // A run that fails keeps what it observed until then.
        let _ = self.commit();
    }
}

/// The observer version in the name of a store file: `observations-<16 hex digits>.sqlite3`.
/// None for any other file, which the store never touches.
fn version_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let version = name.strip_prefix("observations-")?.strip_suffix(".sqlite3")?;
    (version.len() == 16 && version.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| version.to_owned())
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

    #[test]
    fn an_entry_is_read_back_by_another_run() {
        let directory = TempDir::new("store-kept");
        {
            let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
            store.record_listing([(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter()).unwrap();
            store.put(NEW, fingerprint(2), false, &pack(&observed(3)).unwrap()).unwrap();
            // Dropped without a commit: what a failed run leaves.
        }
        let store = Store::open(&directory.0, "00000000000000aa").unwrap();
        assert_eq!(store.listed().unwrap(), [NEW, OLD]);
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
        store.record_listing([(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter()).unwrap();
        put(&mut store, OLD, fingerprint(1), 1);
        put(&mut store, NEW, fingerprint(2), 2);
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);

        // The newer submission is another one now, under its name: it is yet to be observed.
        store.record_listing([(OLD, fingerprint(1)), (NEW, fingerprint(9))].into_iter()).unwrap();
        assert_eq!(sorted(store.observed().unwrap()), [OLD]);
        assert_eq!(exports_of(&store, NEW), None);
        put(&mut store, NEW, fingerprint(9), 9);
        assert_eq!(exports_of(&store, NEW), Some(9));

        // Another archive for once, without the older submission.
        store.record_listing([(NEW, fingerprint(9))].into_iter()).unwrap();
        assert_eq!(
            (store.listed().unwrap(), sorted(store.observed().unwrap())),
            (vec![NEW.to_owned()], vec![NEW.to_owned()])
        );
        assert_eq!(exports_of(&store, OLD), None);

        // The first archive again: what was observed of it serves as it is.
        store.record_listing([(OLD, fingerprint(1)), (NEW, fingerprint(2))].into_iter()).unwrap();
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);
        assert_eq!((exports_of(&store, OLD), exports_of(&store, NEW)), (Some(1), Some(2)));
    }

    #[test]
    fn a_submission_that_could_not_be_read_or_has_no_fingerprint_is_read_again() {
        let directory = TempDir::new("store-again");
        let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
        store.record_listing([(OLD, None), (NEW, fingerprint(2))].into_iter()).unwrap();
        put(&mut store, OLD, None, 1);
        store.put(NEW, fingerprint(2), true, &pack(&observed(0)).unwrap()).unwrap();
        store.commit().unwrap();

        // Both have an entry, which a run without the archive reads, and both are read again
        // by a run with it.
        assert_eq!(sorted(store.observed().unwrap()), [OLD, NEW]);
        assert_eq!(sorted(store.to_read_again().unwrap()), [OLD, NEW]);
        assert_eq!((exports_of(&store, OLD), exports_of(&store, NEW)), (Some(1), Some(0)));

        // Read now, the newer one's entry replaces the one that said it could not be.
        put(&mut store, NEW, fingerprint(2), 2);
        assert_eq!(sorted(store.to_read_again().unwrap()), [OLD]);
        assert_eq!(exports_of(&store, NEW), Some(2));
    }

    #[test]
    fn each_observer_version_has_its_own_entries_and_only_the_last_two_are_kept() {
        let directory = TempDir::new("store-versions");
        let versions = ["00000000000000aa", "00000000000000bb", "00000000000000cc"];
        let file = |version: &str| directory.0.join(format!("observations-{version}.sqlite3"));
        // Files the store did not make are not its to remove.
        let foreign = [directory.0.join("observations-notes.sqlite3"), directory.0.join("manifest.json")];
        for path in &foreign {
            std::fs::write(path, b"another tool's").unwrap();
        }

        for (index, version) in versions.iter().enumerate() {
            let mut store = Store::open(&directory.0, version).unwrap();
            // What another version observed is not this one's.
            assert_eq!(store.observed().unwrap().len(), 0, "{version}");
            store.record_listing([(OLD, fingerprint(1))].into_iter()).unwrap();
            put(&mut store, OLD, fingerprint(1), index + 1);
            store.commit().unwrap();
            let removed = store.remove_old_versions().unwrap();
            assert_eq!(removed, if index == 2 { vec![versions[0].to_owned()] } else { vec![] }, "{version}");
            // File times are coarse on some disks: make each version's file newer than the last.
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(index as u64 * 10);
            File::options().write(true).open(file(version)).unwrap().set_modified(later).unwrap();
        }

        assert!(!file(versions[0]).exists() && file(versions[1]).exists() && file(versions[2]).exists());
        assert!(foreign.iter().all(|path| path.exists()));
        // Back on the version before, its entries are still there.
        let store = Store::open(&directory.0, versions[1]).unwrap();
        assert_eq!(exports_of(&store, OLD), Some(2));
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
    fn a_file_in_another_layout_is_emptied() {
        let directory = TempDir::new("store-format");
        {
            let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
            store.record_listing([(OLD, fingerprint(1))].into_iter()).unwrap();
            put(&mut store, OLD, fingerprint(1), 1);
        }
        let path = directory.0.join("observations-00000000000000aa.sqlite3");
        Connection::open(&path).unwrap().pragma_update(None, "user_version", FORMAT + 1).unwrap();

        let store = Store::open(&directory.0, "00000000000000aa").unwrap();
        assert_eq!((store.observed().unwrap().len(), store.listed().unwrap().len()), (0, 0));
    }

    #[test]
    fn an_entry_that_is_not_what_was_written_is_an_error_that_names_it() {
        let directory = TempDir::new("store-damaged");
        let mut store = Store::open(&directory.0, "00000000000000aa").unwrap();
        store.record_listing([(OLD, fingerprint(1))].into_iter()).unwrap();
        store.put(OLD, fingerprint(1), false, b"not an entry").unwrap();
        store.commit().unwrap();
        let error = store.reader().unwrap().get(OLD).err().expect("the entry is damaged");
        assert!(error.contains(OLD) && error.contains("observations-00000000000000aa.sqlite3"), "{error}");
    }
}
