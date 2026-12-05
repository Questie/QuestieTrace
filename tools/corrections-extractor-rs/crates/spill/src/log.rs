//! Values appended under a key to a file, and read back grouped by key without holding the whole
//! file: what a pass over all submissions collects when it is too much to keep in memory.
//!
//! Reading gives each key all of its values in the order they were appended, and the keys in the
//! order each was first appended, so a merge over the groups gives the same result as one over
//! the same values grouped in memory. A log larger than the segment size is first split by a hash
//! of the key into segment files of about that size; one segment's groups are in memory at a time.
//! A single key whose values exceed the segment size still comes whole: its values are never split.
//!
//! The log is `<varint length><key><value>` records in the shared [`crate::codec`] format; a
//! segment record is the same, preceded by the record's position in the log.

use crate::codec::{read_varint, write_varint, Decode, Encode, Input};
use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use rayon::prelude::*;
use rustc_hash::{FxBuildHasher, FxHasher};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

/// A good segment size where nothing calls for another: a few hundred MB of records in memory at
/// a time (decoded, a few times as much), and few segments for a log of tens of GB.
pub const SEGMENT_BYTES: u64 = 256 << 20;

/// The most segment files one read splits a log into. Each is open while the log is split, so
/// this stays well below the usual limit of 1024 open files (256 on macOS, with a few to spare).
/// A log of more than this many segments' worth gets larger segments instead.
const MAX_SEGMENTS: u64 = 200;

/// A log being written.
pub struct KeyedLog<K, V> {
    path: PathBuf,
    out: BufWriter<File>,
    /// The record being written, and its length: reused, as the fold writes millions.
    record: Vec<u8>,
    length: Vec<u8>,
    records: u64,
    bytes: u64,
    kind: PhantomData<(K, V)>,
}

impl<K: Encode, V: Encode> KeyedLog<K, V> {
    /// An empty log at `path`, replacing any file there. Its directory must exist.
    pub fn create(path: &Path) -> Result<Self> {
        let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
        Ok(KeyedLog {
            path: path.to_owned(),
            out: BufWriter::with_capacity(1 << 16, file),
            record: Vec::new(),
            length: Vec::with_capacity(10),
            records: 0,
            bytes: 0,
            kind: PhantomData,
        })
    }

    pub fn push(&mut self, key: &K, value: &V) -> Result<()> {
        self.record.clear();
        key.encode(&mut self.record);
        value.encode(&mut self.record);
        self.length.clear();
        write_varint(&mut self.length, self.record.len() as u64);
        self.out
            .write_all(&self.length)
            .and_then(|()| self.out.write_all(&self.record))
            .with_context(|| format!("writing {}", self.path.display()))?;
        self.records += 1;
        self.bytes += (self.length.len() + self.record.len()) as u64;
        Ok(())
    }

    /// Records appended so far.
    pub fn records(&self) -> u64 {
        self.records
    }

    /// Bytes appended so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Closes the file; the log can be read from then on.
    pub fn finish(mut self) -> Result<WrittenLog<K, V>> {
        self.out.flush().with_context(|| format!("writing {}", self.path.display()))?;
        Ok(WrittenLog {
            path: self.path,
            records: self.records,
            bytes: self.bytes,
            kind: PhantomData,
        })
    }
}

/// A log written and closed.
pub struct WrittenLog<K, V> {
    path: PathBuf,
    records: u64,
    bytes: u64,
    kind: PhantomData<(K, V)>,
}

/// One key's values, with the position of its first record in the log.
struct Group<V> {
    first: u64,
    values: Vec<V>,
}

impl<K: Decode + Hash + Eq, V: Decode> WrittenLog<K, V> {
    pub fn records(&self) -> u64 {
        self.records
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Every record in the order appended.
    pub fn for_each(&self, mut each: impl FnMut(K, V) -> Result<()>) -> Result<()> {
        let mut reader = Records::open(&self.path)?;
        let mut read = 0;
        while let Some(record) = reader.next_record(false)? {
            let (key, value) = decode_record(record.bytes).with_context(|| describe(&self.path, record.position))?;
            each(key, value)?;
            read += 1;
        }
        all_read(&self.path, read, self.records)
    }

    /// One result per key from `merge` over its values, in the order the keys were first
    /// appended. Holds one segment of about `segment_bytes` of records in memory at a time.
    pub fn merge<R>(&self, segment_bytes: u64, mut merge: impl FnMut(&K, Vec<V>) -> R) -> Result<Vec<(K, R)>> {
        self.merge_segments(segment_bytes, |groups| {
            groups.into_iter().map(|(key, group)| (group.first, merged(&mut merge, key, group))).collect()
        })
    }

    /// [`Self::merge`] with each segment's keys spread over all cores: for merges that take long
    /// on a few keys (spawn clustering).
    pub fn merge_parallel<R: Send>(&self, segment_bytes: u64, merge: impl Fn(&K, Vec<V>) -> R + Sync) -> Result<Vec<(K, R)>>
    where
        K: Send,
        V: Send,
    {
        self.merge_segments(segment_bytes, |groups| merge_on_all_cores(groups, &merge))
    }

    fn merge_segments<R>(
        &self,
        segment_bytes: u64,
        mut merge_groups: impl FnMut(IndexMap<K, Group<V>, FxBuildHasher>) -> Vec<(u64, (K, R))>,
    ) -> Result<Vec<(K, R)>> {
        let segment_count = self.bytes.div_ceil(segment_bytes.max(1)).clamp(1, MAX_SEGMENTS);
        let mut merged: Vec<(u64, (K, R))> = Vec::new();
        if segment_count == 1 {
            // Positions grow with the log, so the groups already come in first-appended order.
            merged.extend(merge_groups(self.read_groups(&self.path, false, self.records)?));
            return Ok(merged.into_iter().map(|(_, result)| result).collect());
        }
        let segments = self.split(segment_count)?;
        let read = (|| -> Result<()> {
            for (path, &records) in segments.paths.iter().zip(&segments.records) {
                merged.extend(merge_groups(self.read_groups(path, true, records)?));
                fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            }
            Ok(())
        })();
        segments.remove_after(read)?;
        merged.sort_unstable_by_key(|(first, _)| *first);
        Ok(merged.into_iter().map(|(_, result)| result).collect())
    }

    /// The log's records spread over `count` segment files by a hash of their key, each record
    /// preceded by its position in the log.
    fn split(&self, count: u64) -> Result<Segments> {
        let dir = self.path.with_extension("segments");
        if dir.exists() {
            fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
        }
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let paths = (0..count).map(|index| dir.join(format!("{index:05}.bin"))).collect();
        let mut segments = Segments {
            dir,
            paths,
            records: vec![0; count as usize],
        };
        let written = (|| -> Result<()> {
            let mut outs = Vec::with_capacity(segments.paths.len());
            for path in &segments.paths {
                let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
                outs.push(BufWriter::with_capacity(1 << 16, file));
            }
            let mut reader = Records::open(&self.path)?;
            let mut header = Vec::with_capacity(20);
            while let Some(record) = reader.next_record(false)? {
                let key = K::decode(&mut Input::new(record.bytes)).with_context(|| describe(&self.path, record.position))?;
                let segment = segment_of(&key, count);
                header.clear();
                write_varint(&mut header, record.position);
                write_varint(&mut header, record.bytes.len() as u64);
                let path = &segments.paths[segment];
                let out = &mut outs[segment];
                out.write_all(&header)
                    .and_then(|()| out.write_all(record.bytes))
                    .with_context(|| format!("writing {}", path.display()))?;
                segments.records[segment] += 1;
            }
            for (out, path) in outs.iter_mut().zip(&segments.paths) {
                out.flush().with_context(|| format!("writing {}", path.display()))?;
            }
            all_read(&self.path, segments.records.iter().sum(), self.records)
        })();
        if let Err(error) = written {
            return Err(segments.remove_after(Err(error)).expect_err("the split failed"));
        }
        Ok(segments)
    }

    /// The groups of one file, in the order their keys first appear in it, which must hold
    /// `records` records. `positioned`: a segment file, whose records carry their position in
    /// the log.
    fn read_groups(&self, path: &Path, positioned: bool, records: u64) -> Result<IndexMap<K, Group<V>, FxBuildHasher>> {
        let mut groups: IndexMap<K, Group<V>, FxBuildHasher> = IndexMap::default();
        let mut reader = Records::open(path)?;
        let mut read = 0;
        while let Some(record) = reader.next_record(positioned)? {
            read += 1;
            let (key, value) = decode_record(record.bytes).with_context(|| describe(path, record.position))?;
            groups
                .entry(key)
                .or_insert_with(|| Group {
                    first: record.position,
                    values: Vec::new(),
                })
                .values
                .push(value);
        }
        all_read(path, read, records)?;
        Ok(groups)
    }

    /// Deletes the log's file.
    pub fn remove(self) -> Result<()> {
        fs::remove_file(&self.path).with_context(|| format!("removing {}", self.path.display()))
    }
}

fn merged<K, V, R>(merge: &mut impl FnMut(&K, Vec<V>) -> R, key: K, group: Group<V>) -> (K, R) {
    let result = merge(&key, group.values);
    (key, result)
}

/// Merges the groups on every core. Rayon hands out keys as threads free up, so a few keys that
/// hold most values do not hold up the rest.
fn merge_on_all_cores<K: Send, V: Send, R: Send>(
    groups: IndexMap<K, Group<V>, FxBuildHasher>,
    merge: &(impl Fn(&K, Vec<V>) -> R + Sync),
) -> Vec<(u64, (K, R))> {
    let groups: Vec<(K, Group<V>)> = groups.into_iter().collect();
    groups
        .into_par_iter()
        .map(|(key, group)| {
            let result = merge(&key, group.values);
            (group.first, (key, result))
        })
        .collect()
}

/// A file that ends where a record ends reads as fewer records, not as an error: the count
/// written tells.
fn all_read(path: &Path, read: u64, written: u64) -> Result<()> {
    if read != written {
        bail!("{}: {read} records read back, {written} were written", path.display());
    }
    Ok(())
}

fn decode_record<K: Decode, V: Decode>(bytes: &[u8]) -> Result<(K, V)> {
    let mut input = Input::new(bytes);
    let key = K::decode(&mut input).context("key")?;
    let value = V::decode(&mut input).context("value")?;
    if !input.is_empty() {
        bail!("bytes left over after the value");
    }
    Ok((key, value))
}

fn segment_of<K: Hash>(key: &K, count: u64) -> usize {
    let mut hasher = FxHasher::default();
    key.hash(&mut hasher);
    // FxHash's low bits are weak for small integers; the multiply's high bits are not.
    ((hasher.finish().wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) % count) as usize
}

/// The segment files of one read, removed with their directory once read.
struct Segments {
    dir: PathBuf,
    paths: Vec<PathBuf>,
    /// Records written to each.
    records: Vec<u64>,
}

impl Segments {
    /// Removes the segments after `outcome`; an error removing them is added to the outcome's.
    fn remove_after(self, outcome: Result<()>) -> Result<()> {
        let removed = fs::remove_dir_all(&self.dir).with_context(|| format!("removing {}", self.dir.display()));
        match (outcome, removed) {
            (Err(error), Err(also)) => Err(error.context(format!("then {also:#}"))),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }
}

/// A record named in an error: its file and its position in the log.
fn describe(path: &Path, position: u64) -> String {
    format!("{} record {position}", path.display())
}

/// One record as read: its position in the log, and its key and value bytes.
struct Record<'b> {
    position: u64,
    bytes: &'b [u8],
}

/// Records read one at a time from a log or segment file.
struct Records {
    path: PathBuf,
    /// The file's size: no record is longer.
    file_bytes: u64,
    input: BufReader<File>,
    buffer: Vec<u8>,
    /// Position of the next record of a log file (segment records carry theirs).
    next_position: u64,
}

impl Records {
    fn open(path: &Path) -> Result<Records> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let file_bytes = file.metadata().with_context(|| format!("reading {}", path.display()))?.len();
        Ok(Records {
            path: path.to_owned(),
            file_bytes,
            input: BufReader::with_capacity(1 << 16, file),
            buffer: Vec::new(),
            next_position: 0,
        })
    }

    /// The next record, or None at the end of the file.
    fn next_record(&mut self, positioned: bool) -> Result<Option<Record<'_>>> {
        // A segment record starts with its position, a log record with its length.
        let Some(first) = self.varint(true)? else { return Ok(None) };
        let (position, length) = if positioned {
            let length = self
                .varint(false)?
                .with_context(|| format!("{}: truncated record header", describe(&self.path, first)))?;
            (first, length)
        } else {
            (self.next_position, first)
        };
        if length > self.file_bytes {
            bail!(
                "{}: a record of {length} bytes in a file of {}",
                describe(&self.path, position),
                self.file_bytes
            );
        }
        let length = usize::try_from(length).with_context(|| describe(&self.path, position))?;
        self.buffer.resize(length, 0);
        self.input
            .read_exact(&mut self.buffer)
            .with_context(|| format!("{}: truncated", describe(&self.path, position)))?;
        self.next_position += 1;
        Ok(Some(Record { position, bytes: &self.buffer }))
    }

    /// A varint; None at the end of the file when `end_allowed`, an error otherwise.
    fn varint(&mut self, end_allowed: bool) -> Result<Option<u64>> {
        let mut bytes = [0u8; 10];
        for count in 1..=bytes.len() {
            match self.input.read_exact(&mut bytes[count - 1..count]) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::UnexpectedEof && count == 1 && end_allowed => return Ok(None),
                Err(error) => return Err(error).with_context(|| format!("reading {}", self.path.display())),
            }
            if bytes[count - 1] & 0x80 == 0 || count == bytes.len() {
                return read_varint(&mut Input::new(&bytes[..count]))
                    .map(Some)
                    .with_context(|| format!("reading {}", self.path.display()));
            }
        }
        unreachable!("the loop returns at its last byte at the latest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!("spill-log-{}-{}-{name}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn written<V: Encode>(dir: &TempDir, records: &[(i64, V)]) -> WrittenLog<i64, V> {
        let mut log = KeyedLog::create(&dir.0.join("log.bin")).unwrap();
        for (key, value) in records {
            log.push(key, value).unwrap();
        }
        assert_eq!(log.records(), records.len() as u64);
        log.finish().unwrap()
    }

    fn texts(values: Vec<String>) -> String {
        values.join(",")
    }

    #[test]
    fn groups_keep_their_values_in_order_and_come_in_the_order_keys_were_first_appended() {
        let dir = TempDir::new("order");
        let records: Vec<(i64, String)> = [(3, "a"), (1, "b"), (3, "c"), (-2, "d"), (1, "e")]
            .map(|(key, value)| (key, value.to_owned()))
            .into();
        let log = written(&dir, &records);
        let expected = vec![(3, "a,c".to_owned()), (1, "b,e".to_owned()), (-2, "d".to_owned())];
        assert_eq!(log.merge(u64::MAX, |_, values| texts(values)).unwrap(), expected);
        // One segment per few records: the split path must give the same groups in the same order.
        assert_eq!(log.merge(4, |_, values| texts(values)).unwrap(), expected);
        assert_eq!(log.merge_parallel(4, |_, values| texts(values)).unwrap(), expected);
    }

    /// Deterministic records over many keys: (key, position in the log).
    fn many_records() -> Vec<(i64, u64)> {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        (0..5000u64)
            .map(|position| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 33) as i64 % 300 - 150, position)
            })
            .collect()
    }

    #[test]
    fn a_log_split_into_many_segments_merges_to_what_grouping_in_memory_gives() {
        let dir = TempDir::new("many");
        let records = many_records();
        let log = written(&dir, &records);
        let mut in_memory: IndexMap<i64, Vec<u64>> = IndexMap::new();
        for &(key, position) in &records {
            in_memory.entry(key).or_default().push(position);
        }
        let expected: Vec<(i64, Vec<u64>)> = in_memory.into_iter().collect();
        assert!(log.bytes() > 64 * 100, "small segments split this log many times over");
        for segment_bytes in [u64::MAX, 4096, 64] {
            assert_eq!(
                log.merge(segment_bytes, |_, values| values).unwrap(),
                expected,
                "segments of {segment_bytes} bytes"
            );
            assert_eq!(
                log.merge_parallel(segment_bytes, |_, values| values).unwrap(),
                expected,
                "parallel, {segment_bytes} bytes"
            );
        }
        let mut read = Vec::new();
        log.for_each(|key, value| {
            read.push((key, value));
            Ok(())
        })
        .unwrap();
        assert_eq!(read, records, "for_each gives the records in the order appended");
    }

    #[test]
    fn a_read_leaves_no_segment_files_and_remove_deletes_the_log() {
        let dir = TempDir::new("cleanup");
        let log = written(&dir, &many_records());
        log.merge(64, |_, values| values.len()).unwrap();
        let left: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["log.bin"]);
        log.remove().unwrap();
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn a_truncated_log_is_an_error_that_names_the_file_not_fewer_records() {
        let dir = TempDir::new("truncated");
        let log = written(&dir, &many_records());
        let path = dir.0.join("log.bin");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        for segment_bytes in [u64::MAX, 64] {
            let error = format!("{:#}", log.merge(segment_bytes, |_, values| values.len()).unwrap_err());
            assert!(error.contains("log.bin") && error.contains("truncated"), "{error}");
        }
        let left: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["log.bin"], "a failed split removes its segment files");
    }

    #[test]
    fn a_log_that_ends_where_a_record_ends_but_too_soon_is_an_error_not_fewer_records() {
        let dir = TempDir::new("short");
        let records = many_records();
        let prefix = {
            let mut log = KeyedLog::create(&dir.0.join("prefix.bin")).unwrap();
            for (key, value) in &records[..1000] {
                log.push(key, value).unwrap();
            }
            log.finish().unwrap().bytes()
        };
        let log = written(&dir, &records);
        let path = dir.0.join("log.bin");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..prefix as usize]).unwrap();
        for segment_bytes in [u64::MAX, 64] {
            let error = format!("{:#}", log.merge(segment_bytes, |_, values| values.len()).unwrap_err());
            assert!(error.contains("1000 records read back, 5000 were written"), "{error}");
        }
        let error = format!("{:#}", log.for_each(|_, _| Ok(())).unwrap_err());
        assert!(error.contains("1000 records read back, 5000 were written"), "{error}");
    }
}
