//! Where a tool reads submissions from: a trace-data checkout, a directory of packs, or the
//! packs of the archive bucket.
//!
//! All three give the same thing: every submission under its key, `<yyyy-mm>/<file>.json`, and
//! for each the [`Submission`] its file holds. A tool that lists and reads through this
//! module does not know which it was given, so every rule it applies afterwards, such as
//! which sessions it leaves out, applies to all alike.
//!
//! A tool reads a listing in batches ([`batches`], [`fetch`]): neighbouring frames of a pack
//! come in one read, which for a bucket is one request in place of one per submission. Nothing
//! read from a bucket is written to disk.

use crate::pack::{self, record_of};
#[cfg(doc)]
use crate::record::Record;
use crate::remote::{ReadBucket, PACKS};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use trace_data::source::list_submissions;
use trace_data::submission::{submission_id_from_path, Submission};
use trace_data::Inflater;

/// One submission, wherever it is stored.
#[derive(Clone, Debug)]
pub struct StoredSubmission {
    /// `<yyyy-mm>/<file>.json`: the name of the submission's file, also for one in a pack.
    pub key: String,
    location: Location,
}

#[derive(Clone, Debug)]
enum Location {
    File(PathBuf),
    /// One frame of a pack, and the fingerprint of what it holds.
    Frame {
        pack: Arc<Pack>,
        offset: u64,
        length: u64,
        content: Fingerprint,
        /// The submission's ids and when it was received, as the pack's index gives them.
        submission_id: String,
        contributor_id: String,
        received_at: String,
    },
}

/// What a submission holds, in 32 bytes: it changes when the submission does. See
/// [`StoredSubmission::fingerprint`].
pub type Fingerprint = [u8; 32];

/// One pack, on disk or in a bucket.
enum Pack {
    Local(PathBuf),
    /// The object as it was listed: its ETag pins every read to it.
    Remote {
        bucket: Arc<dyn ReadBucket>,
        key: String,
        etag: String,
    },
}

impl Pack {
    /// What to call the pack in a message.
    fn name(&self) -> String {
        match self {
            Pack::Local(path) => path.display().to_string(),
            Pack::Remote { bucket, key, .. } => format!("{}/{key}", bucket.name()),
        }
    }

    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, String> {
        match self {
            Pack::Local(path) => {
                let mut file = File::open(path).map_err(|error| error.to_string())?;
                read_range(&mut file, range).map_err(|error| error.to_string())
            }
            Pack::Remote { bucket, key, etag } => bucket.get_range(key, etag, range).map_err(|error| format!("{error:#}")),
        }
    }
}

impl std::fmt::Debug for Pack {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.name())
    }
}

/// Where a tool's submissions are.
#[derive(Clone)]
pub enum Archive {
    /// A trace-data checkout or a directory of packs: see [`list`].
    Directory(PathBuf),
    /// The archive bucket: see [`list_remote`].
    Bucket(Arc<dyn ReadBucket>),
}

impl Archive {
    /// Every submission, newest first.
    pub fn list(&self) -> io::Result<Vec<StoredSubmission>> {
        match self {
            Archive::Directory(directory) => list(directory),
            Archive::Bucket(bucket) => list_remote(bucket.clone(), None),
        }
    }

    /// [`Self::list`], keeping the pack indexes of a bucket in the directory `indexes`, so that
    /// the next listing asks only for those of packs that are new or were written again. See
    /// [`list_remote`]. A directory's indexes are on disk already.
    pub fn list_keeping_indexes(&self, indexes: &Path) -> io::Result<Vec<StoredSubmission>> {
        match self {
            Archive::Directory(directory) => list(directory),
            Archive::Bucket(bucket) => list_remote(bucket.clone(), Some(indexes)),
        }
    }
}

impl std::fmt::Display for Archive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Archive::Directory(directory) => write!(formatter, "{}", directory.display()),
            Archive::Bucket(bucket) => write!(formatter, "bucket {}", bucket.name()),
        }
    }
}

/// Every submission under `directory`, newest first: keys start with the time received.
///
/// `directory` is a trace-data checkout, with `submissions/<yyyy-mm>/*.json`, or holds
/// `packs/`, with `.pack` files at any depth. A submission that is in two packs, which the
/// packing allows, is listed once.
pub fn list(directory: &Path) -> io::Result<Vec<StoredSubmission>> {
    let (checkout, packs) = (directory.join("submissions").is_dir(), directory.join("packs").is_dir());
    if checkout && packs {
        let message = format!(
            "{} holds both submissions/ and packs/: which to read is not for a tool to guess",
            directory.display()
        );
        return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    }
    if packs {
        let mut paths = Vec::new();
        pack_files(&directory.join("packs"), &mut paths)?;
        paths.sort();
        let packs = paths.into_iter().map(|path| Ok((std::fs::metadata(&path)?.len(), Pack::Local(path))));
        return submissions_of(packs.collect::<io::Result<Vec<_>>>()?, None);
    }
    let files = list_submissions(directory)?;
    Ok(files.into_iter().map(|file| StoredSubmission::file(file.key, file.path)).collect())
}

/// Threads that read the pack indexes of a bucket at once. Each waits for the provider nearly
/// all of its time, so they are more than a machine has cores: on 2026-12-05, 28 threads
/// got 104 requests a second answered where 8 got 40.
const INDEX_READERS: usize = 32;

/// Every submission in the packs of `bucket` (`packs/`, at any depth), newest first, as [`list`]
/// gives those of a directory of the same packs. Only each pack's index is downloaded.
///
/// With `indexes`, a directory this function keeps to itself, an index is downloaded once: it
/// is kept there under the pack's key and ETag, and read from there for as long as the bucket
/// lists the pack with both. The indexes of packs that are gone or were written again are
/// removed. Reading the indexes of the archive's 1,960 packs took 37 s on 2026-12-05.
pub fn list_remote(bucket: Arc<dyn ReadBucket>, indexes: Option<&Path>) -> io::Result<Vec<StoredSubmission>> {
    let mut listed = bucket.list(PACKS).map_err(|error| io::Error::other(format!("{error:#}")))?;
    listed.sort_by(|a, b| a.key.cmp(&b.key));
    // Anything else under packs/ is not a pack, such as the folder markers some tools create.
    let packs = listed.into_iter().filter(|object| object.key.ends_with(".pack")).map(|object| {
        let pack = Pack::Remote {
            bucket: bucket.clone(),
            key: object.key,
            etag: object.etag,
        };
        (object.size, pack)
    });
    let packs: Vec<(u64, Pack)> = packs.collect();
    let kept = match indexes {
        Some(directory) => {
            std::fs::create_dir_all(directory).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", directory.display())))?;
            // What is there and no listed pack's index: the index of a pack that is gone. A
            // bucket that lists no pack at all is likelier broken than emptied: nothing is
            // removed for it.
            let listed: HashSet<PathBuf> = packs.iter().filter_map(|(_, pack)| kept_index_path(directory, pack)).collect();
            for entry in std::fs::read_dir(directory)? {
                let path = entry?.path();
                if !listed.is_empty() && path.extension().is_some_and(|extension| extension == KEPT_INDEX) && !listed.contains(&path) {
                    match std::fs::remove_file(&path) {
                        // Another run that lists the same bucket removed it first.
                        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                        _ => {}
                    }
                }
            }
            Some(directory)
        }
        None => None,
    };
    let readers = rayon::ThreadPoolBuilder::new().num_threads(INDEX_READERS).build().map_err(io::Error::other)?;
    readers.install(|| submissions_of(packs, kept))
}

/// The extension of a kept pack index. Files of the indexes directory without it are not touched.
const KEPT_INDEX: &str = "packindex";

/// Where the index of a bucket's pack is kept: a name made of its key and ETag, so that a pack
/// written again under its key has another.
fn kept_index_path(directory: &Path, pack: &Pack) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let Pack::Remote { key, etag, .. } = pack else { return None };
    let mut hash = Sha256::new();
    hash.update((key.len() as u64).to_le_bytes());
    hash.update(key.as_bytes());
    hash.update(etag.as_bytes());
    let name: String = hash.finalize()[..16].iter().map(|byte| format!("{byte:02x}")).collect();
    Some(directory.join(format!("{name}.{KEPT_INDEX}")))
}

/// The parts of a pack that [`pack::read_index`] asked for, as a kept index holds them: each as
/// where it starts, where it ends, and its bytes.
type IndexParts = Vec<(Range<u64>, Vec<u8>)>;

fn index_parts(kept: &[u8]) -> Option<IndexParts> {
    let mut parts = Vec::new();
    let mut rest = kept;
    while !rest.is_empty() {
        let (start, end) = (
            u64::from_le_bytes(rest.get(..8)?.try_into().ok()?),
            u64::from_le_bytes(rest.get(8..16)?.try_into().ok()?),
        );
        let length = usize::try_from(end.checked_sub(start)?).ok()?;
        parts.push((start..end, rest.get(16..16 + length)?.to_vec()));
        rest = &rest[16 + length..];
    }
    Some(parts)
}

/// The index of a pack: from `kept`, where it is the index of this pack as it is now, or else
/// read from the pack and kept there.
fn read_index_keeping(pack: &Pack, length: u64, kept: Option<PathBuf>) -> Result<Vec<pack::Entry>, String> {
    let Some(path) = kept else {
        return pack::read_index(length, |range| pack.read(range));
    };
    // A kept index that does not read as this pack's is no index: it is read again.
    if let Some(parts) = std::fs::read(&path).ok().as_deref().and_then(index_parts) {
        let from_kept = |range: Range<u64>| {
            let part = parts.iter().find(|(kept, _)| *kept == range);
            part.map(|(_, bytes)| bytes.clone()).ok_or_else(|| "not kept".to_owned())
        };
        if let Ok(entries) = pack::read_index(length, from_kept) {
            return Ok(entries);
        }
    }
    let mut parts: IndexParts = Vec::new();
    let entries = pack::read_index(length, |range| {
        let bytes = pack.read(range.clone())?;
        parts.push((range, bytes.clone()));
        Ok(bytes)
    })?;
    let mut kept = Vec::new();
    for (range, bytes) in &parts {
        kept.extend(range.start.to_le_bytes());
        kept.extend(range.end.to_le_bytes());
        kept.extend(bytes);
    }
    // Written beside and renamed: a file with the extension is always a whole index. The name
    // beside is this thread's of this process: another run may keep the same index at once.
    let beside = path.with_extension(format!("{KEPT_INDEX}-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::write(&beside, kept)
        .and_then(|()| std::fs::rename(&beside, &path))
        .map_err(|error| format!("its index cannot be kept in {}: {error}", path.display()))?;
    Ok(entries)
}

/// Every submission of `packs`, each given with its length. A pack whose index cannot be read
/// is an error: a listing is all of the submissions or none. With `indexes`, the indexes of a
/// bucket's packs are kept in that directory.
fn submissions_of(packs: Vec<(u64, Pack)>, indexes: Option<&Path>) -> io::Result<Vec<StoredSubmission>> {
    let listed = packs
        .into_par_iter()
        .map(|(length, pack)| {
            let kept = indexes.and_then(|directory| kept_index_path(directory, &pack));
            let entries = read_index_keeping(&pack, length, kept).map_err(|message| io::Error::other(format!("{}: {message}", pack.name())))?;
            let pack = Arc::new(pack);
            Ok(entries
                .into_iter()
                .map(|entry| StoredSubmission {
                    location: Location::Frame {
                        pack: pack.clone(),
                        offset: entry.offset,
                        length: entry.length,
                        content: content_of(&entry),
                        submission_id: entry.submission_id,
                        contributor_id: entry.contributor_id,
                        received_at: entry.received_at,
                    },
                    key: entry.name,
                })
                .collect::<Vec<_>>())
        })
        .collect::<io::Result<Vec<_>>>()?;

    // The first copy of each, in the order the packs were given in.
    let mut seen = HashSet::new();
    let mut submissions: Vec<StoredSubmission> = listed.into_iter().flatten().filter(|stored| seen.insert(stored.key.clone())).collect();
    submissions.sort_by(|a, b| b.key.cmp(&a.key));
    Ok(submissions)
}

/// The fingerprint of a pack's submission, from its index entry: the ids a reader takes from
/// the file, and the checksum of each export as a reader gets it. Where the frame lies and how
/// it is encoded are not part of it: a pack written again holds the same submissions.
fn content_of(entry: &pack::Entry) -> Fingerprint {
    let ids = [&entry.submission_id, &entry.contributor_id, &entry.received_at];
    fingerprint_of(ids, entry.exports.iter().map(|(_, export)| export))
}

/// The fingerprint of a submission with these ids (its own, its contributor's, when it was
/// received) and these checksums of its exports.
fn fingerprint_of<'d>(ids: [&String; 3], exports: impl Iterator<Item = &'d pack::Sha256Digest>) -> Fingerprint {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for text in ids {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    for export in exports {
        hash.update(export);
    }
    hash.finalize().into()
}

/// The submission a frame holds, which must be the one the pack's index lists under `key` with
/// the fingerprint `content`.
///
/// The fingerprint is what a tool keeps its work on a submission under, and the index wrote it
/// when the pack was made. Comparing it with what is read now makes it the fingerprint of what
/// the tool was given: a reader that came to decode a frame differently would otherwise go
/// unnoticed, by the tool and by what it kept.
fn read_frame(frame: &[u8], key: &str, content: &Fingerprint, inflater: &mut Inflater) -> Result<Submission, String> {
    let (submission, exports) = record_of(frame, key)?.read(inflater)?;
    let ids = [&submission.submission_id, &submission.contributor_id, &submission.received_at];
    if fingerprint_of(ids, exports.iter()) != *content {
        return Err(format!("{key}: what its frame reads as is not what the pack's index lists"));
    }
    Ok(submission)
}

/// Links are followed, so that packs on several disks can be read as one directory. A link
/// that leads nowhere is an error: what it should have led to would be missing unnoticed.
fn pack_files(directory: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let kind = std::fs::metadata(&path).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
        if kind.is_dir() {
            pack_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "pack") {
            found.push(path);
        }
    }
    Ok(())
}

fn read_range(file: &mut File, range: Range<u64>) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; (range.end - range.start) as usize];
    file.seek(SeekFrom::Start(range.start))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The most frames one batch reads at once, in bytes. Large enough that a bucket is asked a few
/// times per pack, small enough that the threads of a run hold little at a time and a request
/// that fails repeats little.
const BATCH_BYTES: u64 = 16 << 20;

/// Splits a listing into batches, as ranges of it, each read at once by [`fetch`]: submissions
/// that follow each other in the listing and whose frames lie back to back in one pack. A
/// submission that is a file, or a frame with no such neighbour, is a batch of its own.
pub fn batches(listing: &[StoredSubmission]) -> Vec<Range<usize>> {
    batches_of(listing, BATCH_BYTES)
}

fn batches_of(listing: &[StoredSubmission], most_bytes: u64) -> Vec<Range<usize>> {
    let mut batches = Vec::new();
    // The batch being built: where it starts in the listing, and the bytes of its pack it spans.
    let mut open: Option<(usize, &Arc<Pack>, Range<u64>)> = None;
    for (index, stored) in listing.iter().enumerate() {
        let frame = match &stored.location {
            Location::Frame { pack, offset, length, .. } => Some((pack, *offset..*offset + *length)),
            Location::File(_) => None,
        };
        if let (Some((_, pack, span)), Some((frame_pack, frame))) = (&mut open, &frame) {
            let joins = Arc::ptr_eq(pack, frame_pack) && (frame.end == span.start || frame.start == span.end);
            if joins && span.end - span.start + (frame.end - frame.start) <= most_bytes {
                *span = span.start.min(frame.start)..span.end.max(frame.end);
                continue;
            }
        }
        if let Some((start, ..)) = open.take() {
            batches.push(start..index);
        }
        match frame {
            Some((pack, span)) => open = Some((index, pack, span)),
            None => batches.push(index..index + 1),
        }
    }
    if let Some((start, ..)) = open {
        batches.push(start..listing.len());
    }
    batches
}

/// Reads a batch: one of [`batches`], or any single submission.
///
/// Fails only for a bucket, when the download does: what the batch holds would otherwise be
/// missing from a run that looks complete. A file or a local pack that cannot be read gives
/// unreadable submissions, which a tool reports as it reports any file it could not read: for a
/// pack, every submission of the batch, as they are read together.
pub fn fetch(batch: &[StoredSubmission]) -> io::Result<Fetched<'_>> {
    let frames = batch.iter().map(|stored| match &stored.location {
        Location::Frame { pack, offset, length, .. } => Some((pack, *offset..*offset + *length)),
        Location::File(_) => None,
    });
    let frames: Vec<(&Arc<Pack>, Range<u64>)> = frames.flatten().collect();
    let Some((pack, first)) = frames.first() else {
        return match batch {
            [_] => Ok(Fetched { batch, frames: None }),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a batch: files are read one at a time")),
        };
    };
    let span = frames
        .iter()
        .fold(first.clone(), |span, (_, frame)| span.start.min(frame.start)..span.end.max(frame.end));
    let covered: u64 = frames.iter().map(|(_, frame)| frame.end - frame.start).sum();
    if frames.len() != batch.len() || frames.iter().any(|(other, _)| !Arc::ptr_eq(pack, other)) || covered != span.end - span.start {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a batch: its frames are not back to back in one pack",
        ));
    }
    // A frame of no bytes, which a damaged index can name, is not asked for: it reads as the
    // unreadable submission it is, in a bucket as on disk.
    let read = if span.is_empty() { Ok(Vec::new()) } else { pack.read(span.clone()) };
    let bytes = match (read, pack.as_ref()) {
        (Err(message), Pack::Remote { .. }) => return Err(io::Error::other(message)),
        (bytes, _) => bytes,
    };
    Ok(Fetched {
        batch,
        frames: Some((span.start, bytes)),
    })
}

/// A batch as [`fetch`] read it.
pub struct Fetched<'b> {
    batch: &'b [StoredSubmission],
    /// For frames: where the bytes read start in the pack, and those bytes or why the local
    /// pack could not be read. None for a file, which is read when it is asked for.
    frames: Option<(u64, Result<Vec<u8>, String>)>,
}

impl Fetched<'_> {
    /// The frame of the batch's submission `index`, with its pack's name for messages.
    fn frame(&self, index: usize) -> Option<(String, Result<&[u8], String>)> {
        let Location::Frame { pack, offset, length, .. } = &self.batch[index].location else {
            return None;
        };
        let (start, bytes) = self.frames.as_ref().expect("a batch of frames was read");
        let frame = bytes.as_ref().map_err(Clone::clone).map(|bytes| {
            let from = (offset - start) as usize;
            &bytes[from..from + *length as usize]
        });
        Some((pack.name(), frame))
    }

    /// The batch's submission `index`, read and inflated. Never fails: what went wrong is kept
    /// in the submission, as [`Submission::read`] keeps it for a file, and a tool reports it as
    /// it reports a file it could not read.
    pub fn submission(&self, index: usize, inflater: &mut Inflater) -> Submission {
        let stored = &self.batch[index];
        match (&stored.location, self.frame(index)) {
            (Location::File(path), _) => Submission::read(path, inflater),
            (Location::Frame { content, .. }, Some((pack, frame))) => {
                let read = frame.and_then(|frame| read_frame(frame, &stored.key, content, inflater));
                read.unwrap_or_else(|message| Submission::unreadable(stored.id_in_name(), format!("unreadable in {pack}: {message}")))
            }
            (Location::Frame { .. }, None) => unreachable!("a frame has a frame"),
        }
    }

    /// The file of the batch's submission `index`: read, or for one in a pack written back
    /// ([`Record::to_file`]).
    pub fn file_bytes(&self, index: usize) -> Result<Vec<u8>, String> {
        let stored = &self.batch[index];
        match (&stored.location, self.frame(index)) {
            (Location::File(path), _) => std::fs::read(path).map_err(|error| format!("{}: {error}", path.display())),
            (_, Some((pack, frame))) => record_of(frame.map_err(|message| format!("{pack}: {message}"))?, &stored.key)?.to_file(),
            (Location::Frame { .. }, None) => unreachable!("a frame has a frame"),
        }
    }
}

impl StoredSubmission {
    /// A submission that is a file of its own.
    pub fn file(key: String, path: PathBuf) -> Self {
        StoredSubmission {
            key,
            location: Location::File(path),
        }
    }

    /// The id in the submission's name: what a reader falls back on when the file names none.
    pub fn id_in_name(&self) -> String {
        submission_id_from_path(Path::new(&self.key))
    }

    /// What tells a tool that the submission is still the one it read before, without reading
    /// it. For one in a pack it is taken from the pack's index, and stays the same when the
    /// pack is written again or lies elsewhere. For a file it is its size and the time it was
    /// last written. None for a file that cannot be looked at.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        use sha2::{Digest, Sha256};
        match &self.location {
            Location::Frame { content, .. } => Some(*content),
            Location::File(path) => {
                let file = std::fs::metadata(path).ok()?;
                let written = file.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
                let mut hash = Sha256::new();
                hash.update(b"file");
                hash.update(file.len().to_le_bytes());
                hash.update(written.as_nanos().to_le_bytes());
                Some(hash.finalize().into())
            }
        }
    }

    /// The submission's id, known without reading the submission. For one in a pack it is the
    /// id its index gives, which is read as the extractors read it: the file's `id`, else the
    /// id in its name. For a file it is the id in its name, which is what trace-data names its
    /// files by: the `id` in the file is only known by reading it.
    pub fn submission_id(&self) -> Cow<'_, str> {
        match &self.location {
            Location::Frame { submission_id, .. } => Cow::Borrowed(submission_id),
            Location::File(_) => Cow::Owned(self.id_in_name()),
        }
    }

    /// The pseudonymous id of whoever sent the submission, as its pack's index gives it. None
    /// for a file: only reading it would tell.
    pub fn contributor_id(&self) -> Option<&str> {
        match &self.location {
            Location::Frame { contributor_id, .. } => Some(contributor_id),
            Location::File(_) => None,
        }
    }

    /// When trace-data received the submission (ISO 8601), as its pack's index gives it. None
    /// for a file: only reading it would tell.
    pub fn received_at(&self) -> Option<&str> {
        match &self.location {
            Location::Frame { received_at, .. } => Some(received_at),
            Location::File(_) => None,
        }
    }

    /// The submission's file: read, or for one in a pack written back ([`Record::to_file`]).
    pub fn file_bytes(&self) -> Result<Vec<u8>, String> {
        let fetched = fetch(std::slice::from_ref(self)).map_err(|error| error.to_string())?;
        fetched.file_bytes(0)
    }

    /// Reads and inflates this one submission, from a file or a local pack. Never fails: what
    /// went wrong is kept in the submission, as [`Submission::read`] keeps it for a file.
    ///
    /// A submission in a bucket is not read this way, and says so as its error: here a download
    /// that failed would be one more unreadable submission in a run that goes on. A tool that
    /// reads a bucket reads in batches ([`fetch`]), where it is an error.
    pub fn read(&self, inflater: &mut Inflater) -> Submission {
        if let Location::Frame { pack, .. } = &self.location {
            if matches!(pack.as_ref(), Pack::Remote { .. }) {
                let message = format!("in {}: a bucket is read in batches (source::fetch), not one submission at a time", pack.name());
                return Submission::unreadable(self.id_in_name(), message);
            }
        }
        match fetch(std::slice::from_ref(self)) {
            Ok(fetched) => fetched.submission(0, inflater),
            Err(error) => Submission::unreadable(self.id_in_name(), error.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pack::tests::{export_string, file, options, pack_of, read, trace};
    use crate::pack::PackReader;
    use crate::remote::tests::provider;
    use crate::remote::MemoryBucket;

    /// A directory under the system's temporary one, removed when the test ends.
    pub(crate) struct Scratchpad(pub(crate) PathBuf);

    impl Scratchpad {
        pub(crate) fn new(test: &str) -> Self {
            let path = std::env::temp_dir().join(format!("trace-pack-source-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Scratchpad(path)
        }

        pub(crate) fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Scratchpad {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Three submissions: two with a trace, of which one rounds `tp`, and one whose export
    /// does not inflate.
    fn submissions() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("2026-11/2026-11-08_180000Z_aaa.json", file(&export_string(&trace(7.370141)))),
            ("2026-11/2026-11-08_190000Z_bbb.json", file(&export_string(&trace(1.25)))),
            ("2026-12/2026-12-01_000000Z_ccc.json", file("!QuestieTrace:1!broken!End:QuestieTrace:1!")),
        ]
    }

    /// The same submissions as a checkout and as packs: two packs, in neither key order nor
    /// one pack per month.
    fn both(scratch: &Scratchpad) -> (PathBuf, PathBuf) {
        let files = submissions();
        for (name, bytes) in &files {
            scratch.write(&format!("checkout/submissions/{name}"), bytes);
        }
        let (first, _) = pack_of(&[files[2].clone(), files[0].clone()], &options());
        let (second, _) = pack_of(&[files[1].clone()], &options());
        scratch.write("packed/packs/2026/12/01/00-x.pack", &first);
        scratch.write("packed/packs/2026/11/10/19-y.pack", &second);
        (scratch.0.join("checkout"), scratch.0.join("packed"))
    }

    #[test]
    fn packs_list_and_read_as_the_checkout_they_were_made_from() {
        let scratch = Scratchpad::new("same");
        let (checkout, packed) = both(&scratch);

        let (from_files, from_packs) = (list(&checkout).unwrap(), list(&packed).unwrap());

        // The same keys in the same order, newest first, whatever pack each is in.
        let keys = |listed: &[StoredSubmission]| listed.iter().map(|stored| stored.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&from_packs), keys(&from_files));
        assert_eq!(
            keys(&from_packs),
            [
                "2026-12/2026-12-01_000000Z_ccc.json",
                "2026-11/2026-11-08_190000Z_bbb.json",
                "2026-11/2026-11-08_180000Z_aaa.json"
            ]
        );

        // And for each the same ids, errors and traces.
        let mut inflater = Inflater::new();
        for (packed, filed) in from_packs.iter().zip(&from_files) {
            assert_eq!(read(&packed.read(&mut inflater)), read(&filed.read(&mut inflater)), "{}", packed.key);
        }
        // Of which one decodes to a trace and one fails as its file does.
        assert_eq!(read(&from_packs[2].read(&mut inflater)).5.len(), 1);
        assert!(read(&from_packs[0].read(&mut inflater)).3.is_some() || !read(&from_packs[0].read(&mut inflater)).4.is_empty());
    }

    /// What `trace-pack unpack` writes: files the extractors read as they read the packs, so the
    /// TypeScript extractor, which reads files only, can be compared with the Rust one.
    #[test]
    fn a_submission_written_back_from_its_pack_reads_as_its_file_and_one_kept_whole_is_its_file() {
        let scratch = Scratchpad::new("written-back");
        let (checkout, packed) = both(&scratch);
        let (from_files, from_packs) = (list(&checkout).unwrap(), list(&packed).unwrap());

        let mut inflater = Inflater::new();
        for (packed, filed) in from_packs.iter().zip(&from_files) {
            let written = packed.file_bytes().unwrap();
            let rewritten = Submission::from_json(&written, packed.id_in_name(), &mut inflater);
            assert_eq!(read(&rewritten), read(&filed.read(&mut inflater)), "{}", packed.key);
        }
        // The submission whose export does not inflate is kept whole, and comes back as it was.
        let broken = &submissions()[2];
        assert_eq!(from_packs[0].key, broken.0);
        assert_eq!(from_packs[0].file_bytes().unwrap(), broken.1);
        // A file is its own bytes.
        assert_eq!(from_files[1].file_bytes().unwrap(), submissions()[1].1);
    }

    #[test]
    fn a_submission_in_two_packs_is_listed_once() {
        let scratch = Scratchpad::new("twice");
        let files = submissions();
        let (both, _) = pack_of(&files[..2], &options());
        let (again, _) = pack_of(&files[1..2], &options());
        scratch.write("packs/a.pack", &both);
        scratch.write("packs/b.pack", &again);

        let listed = list(&scratch.0).unwrap();

        assert_eq!(listed.iter().map(|stored| stored.key.as_str()).collect::<Vec<_>>(), [files[1].0, files[0].0]);
    }

    /// What `trace-pack list --trace-data` prints: each key with the ids of its own index entry,
    /// whichever pack it is in, and once when it is in two.
    #[test]
    fn each_submission_has_the_ids_and_time_of_its_own_index_entry() {
        let scratch = Scratchpad::new("index-ids");
        let sent = |id: &str, contributor: &str, received_at: &str| {
            let export = export_string(&trace(1.25));
            let file = format!(r#"{{"id": "{id}", "contributor_id": "{contributor}", "received_at": "{received_at}", "export_string": "{export}"}}"#);
            file.into_bytes()
        };
        let files = [
            ("2026-11/2026-11-08_180000Z_aaa.json", sent("aaa", "first", "2026-11-08T18:00:00.1Z")),
            ("2026-11/2026-11-08_190000Z_bbb.json", sent("bbb", "second", "2026-11-08T19:00:00.2Z")),
            ("2026-11/2026-11-08_200000Z_ccc.json", sent("ccc", "first", "2026-11-08T20:00:00.3Z")),
        ];
        let (one, _) = pack_of(&files[..2], &options());
        let (other, _) = pack_of(&files[1..], &options());
        scratch.write("packs/a.pack", &one);
        scratch.write("packs/b.pack", &other);

        let listed = list(&scratch.0).unwrap();

        let fields: Vec<_> = listed
            .iter()
            .map(|stored| (stored.key.as_str(), stored.submission_id(), stored.contributor_id(), stored.received_at()))
            .collect();
        assert_eq!(
            fields,
            [
                (files[2].0, "ccc".into(), Some("first"), Some("2026-11-08T20:00:00.3Z")),
                (files[1].0, "bbb".into(), Some("second"), Some("2026-11-08T19:00:00.2Z")),
                (files[0].0, "aaa".into(), Some("first"), Some("2026-11-08T18:00:00.1Z")),
            ]
        );
    }

    /// Packs on two disks, read as one: a directory of links. One that leads nowhere, as when
    /// its disk is not mounted, must not read as a smaller archive.
    #[test]
    fn packs_behind_links_are_read_and_a_link_that_leads_nowhere_is_an_error() {
        let scratch = Scratchpad::new("links");
        let files = submissions();
        let (first, _) = pack_of(&files[..1], &options());
        let (second, _) = pack_of(&files[1..], &options());
        scratch.write("disk-a/packs/a.pack", &first);
        scratch.write("disk-b/packs/b.pack", &second);
        let joined = scratch.0.join("joined/packs");
        std::fs::create_dir_all(&joined).unwrap();
        for disk in ["disk-a", "disk-b"] {
            std::os::unix::fs::symlink(scratch.0.join(disk).join("packs"), joined.join(disk)).unwrap();
        }

        assert_eq!(list(&scratch.0.join("joined")).unwrap().len(), 3);

        std::fs::rename(scratch.0.join("disk-b"), scratch.0.join("disk-b-unmounted")).unwrap();
        let error = list(&scratch.0.join("joined")).unwrap_err().to_string();
        assert!(error.contains("disk-b"), "{error}");
    }

    #[test]
    fn a_damaged_frame_is_one_unreadable_submission_that_names_its_pack() {
        let scratch = Scratchpad::new("damaged");
        let files = submissions();
        let (mut pack, _) = pack_of(&files[..2], &options());
        let first = PackReader::open(&pack).unwrap().entries()[0].clone();
        pack[(first.offset + first.length / 2) as usize] ^= 1;
        scratch.write("packs/a.pack", &pack);

        let listed = list(&scratch.0).unwrap();
        let mut inflater = Inflater::new();
        let damaged = listed.iter().find(|stored| stored.key == first.name).unwrap().read(&mut inflater);
        let other = listed.iter().find(|stored| stored.key != first.name).unwrap().read(&mut inflater);

        let (id, _, _, error, _, traces) = read(&damaged);
        assert_eq!((id.as_str(), traces.len()), ("aaa", 0));
        assert!(error.as_ref().is_some_and(|error| error.contains("a.pack")), "{error:?}");
        assert_eq!(read(&other).5.len(), 1);
    }

    /// Every submission of [`submissions`] in one pack in a bucket, with the pack and the
    /// bucket's listing of it. Frames are in the order received, so the listing, newest first,
    /// runs through the pack backwards.
    fn in_one_remote_pack() -> (Arc<MemoryBucket>, Vec<u8>, Vec<StoredSubmission>) {
        let (pack, _) = pack_of(&submissions(), &options());
        let bucket = Arc::new(MemoryBucket::new());
        bucket.put("packs/2026/12/01/00-x.pack", pack.clone());
        let listed = list_remote(bucket.clone(), None).unwrap();
        (bucket, pack, listed)
    }

    #[test]
    fn the_packs_of_a_bucket_list_and_read_as_the_same_packs_on_disk() {
        let scratch = Scratchpad::new("bucket");
        let (_, packed) = both(&scratch);
        let bucket = Arc::new(MemoryBucket::new());
        for pack in ["packs/2026/12/01/00-x.pack", "packs/2026/11/10/19-y.pack"] {
            bucket.put(pack, std::fs::read(packed.join(pack)).unwrap());
        }
        // A folder marker, which some tools create, and whatever else lies there are no packs.
        bucket.put("packs/2026/", Vec::new());
        bucket.put("packs/readme.txt", b"not a pack".to_vec());
        bucket.put("loose/2026-12/2026-12-02_000000Z_ddd.json", b"{}".to_vec());

        let (on_disk, in_bucket) = (list(&packed).unwrap(), list_remote(bucket, None).unwrap());

        let keys = |listed: &[StoredSubmission]| listed.iter().map(|stored| stored.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&in_bucket), keys(&on_disk));
        assert_eq!(in_bucket.len(), 3);
        let mut inflater = Inflater::new();
        for (remote, local) in in_bucket.iter().zip(&on_disk) {
            let fetched = fetch(std::slice::from_ref(remote)).unwrap();
            assert_eq!(read(&fetched.submission(0, &mut inflater)), read(&local.read(&mut inflater)), "{}", remote.key);
            assert_eq!(fetched.file_bytes(0), local.file_bytes(), "{}", remote.key);
        }
    }

    #[test]
    fn neighbouring_frames_of_a_pack_are_one_batch_and_one_download() {
        let (bucket, pack, listed) = in_one_remote_pack();
        let entries = PackReader::open(&pack).unwrap().entries().to_vec();
        let for_the_listing = bucket.downloads().len();

        assert_eq!(batches(&listed), vec![0..3]);
        let fetched = fetch(&listed).unwrap();

        // One request, from the start of the pack's first frame to the end of its last.
        let whole = entries[0].offset..entries[2].offset + entries[2].length;
        assert_eq!(bucket.downloads()[for_the_listing..], [("packs/2026/12/01/00-x.pack".to_owned(), whole)]);
        // Each submission is its own frame of what came: the newest is the pack's last.
        let mut inflater = Inflater::new();
        for (index, (name, bytes)) in submissions().iter().rev().enumerate() {
            assert_eq!(listed[index].key, *name);
            let from_file = Submission::from_json(bytes, listed[index].id_in_name(), &mut inflater);
            assert_eq!(read(&fetched.submission(index, &mut inflater)), read(&from_file), "{name}");
        }
    }

    #[test]
    fn a_batch_ends_where_the_listing_leaves_the_pack_or_skips_a_frame_and_at_its_size() {
        let (_, pack, listed) = in_one_remote_pack();
        let entries = PackReader::open(&pack).unwrap().entries().to_vec();

        // A sample without the middle submission: its neighbours are not back to back.
        let sample = [listed[0].clone(), listed[2].clone()];
        assert_eq!(batches(&sample), [0..1, 1..2]);
        // Room for the two newest frames only.
        assert_eq!(batches_of(&listed, entries[1].length + entries[2].length), [0..2, 2..3]);
        // A frame over the size is read alone, not left out.
        assert_eq!(batches_of(&listed, 1), [0..1, 1..2, 2..3]);

        // Two packs: the newest and the oldest submission share one, back to back, but the
        // listing visits the other pack between them.
        let scratch = Scratchpad::new("batches");
        let (checkout, packed) = both(&scratch);
        assert_eq!(batches(&list(&packed).unwrap()), [0..1, 1..2, 2..3]);
        // Files are read one at a time.
        assert_eq!(batches(&list(&checkout).unwrap()), [0..1, 1..2, 2..3]);
        assert_eq!(batches(&[]), []);

        // Frames of two packs whose positions happen to meet are still two reads.
        let frame = |pack: &Arc<Pack>, offset: u64| StoredSubmission {
            key: format!("2026-12/{offset}.json"),
            location: Location::Frame {
                pack: pack.clone(),
                offset,
                length: 100,
                content: [0; 32],
                submission_id: offset.to_string(),
                contributor_id: String::new(),
                received_at: String::new(),
            },
        };
        let (one, other) = (Arc::new(Pack::Local("one.pack".into())), Arc::new(Pack::Local("other.pack".into())));
        assert_eq!(batches(&[frame(&one, 216), frame(&one, 116), frame(&other, 16)]), [0..2, 2..3]);
    }

    #[test]
    fn a_download_that_fails_is_an_error_and_a_damaged_frame_one_unreadable_submission() {
        let (bucket, mut pack, listed) = in_one_remote_pack();

        bucket.fail_after(Some(0));
        let error = fetch(&listed).err().expect("the download failed").to_string();
        assert!(error.contains("no answer"), "{error}");
        // Nothing of the batch was read as unreadable: the next attempt reads all of it.
        bucket.fail_after(None);
        let mut inflater = Inflater::new();
        assert_eq!(read(&fetch(&listed).unwrap().submission(2, &mut inflater)).5.len(), 1);

        // Bytes that arrived but do not decompress are that submission's trouble alone.
        let oldest = PackReader::open(&pack).unwrap().entries()[0].clone();
        pack[(oldest.offset + oldest.length / 2) as usize] ^= 1;
        bucket.put("packs/2026/12/01/00-x.pack", pack);
        let listed = list_remote(bucket, None).unwrap();
        let fetched = fetch(&listed).unwrap();
        let (id, _, _, error, _, traces) = read(&fetched.submission(2, &mut inflater));
        assert_eq!((id.as_str(), traces.len()), ("aaa", 0));
        assert!(
            error.as_ref().is_some_and(|error| error.contains("memory/packs/2026/12/01/00-x.pack")),
            "{error:?}"
        );
        assert_eq!(read(&fetched.submission(1, &mut inflater)).5.len(), 1);
    }

    /// The compactor takes a removed submission out of its pack under the same key. Frames of
    /// the pack as it was listed are then other bytes.
    #[test]
    fn a_pack_rewritten_after_it_was_listed_is_an_error() {
        let (bucket, _, listed) = in_one_remote_pack();
        let (rewritten, _) = pack_of(&submissions()[1..], &options());
        bucket.put("packs/2026/12/01/00-x.pack", rewritten);

        let error = fetch(&listed).err().expect("the pack changed").to_string();

        assert!(error.contains("changed since it was listed"), "{error}");
    }

    #[test]
    fn a_pack_of_a_bucket_that_does_not_open_fails_the_listing() {
        let (bucket, _, _) = in_one_remote_pack();
        bucket.put("packs/2026/12/02/00-y.pack", b"not a pack".to_vec());
        let error = list_remote(bucket, None).unwrap_err().to_string();
        assert!(error.contains("memory/packs/2026/12/02/00-y.pack"), "{error}");
    }

    /// A damaged index can name a frame of no bytes. Nothing is asked of the bucket for it.
    #[test]
    fn a_frame_of_no_bytes_is_an_unreadable_submission_in_a_bucket_too() {
        let (bucket, _, listed) = in_one_remote_pack();
        let mut empty = listed[0].clone();
        let Location::Frame { length, .. } = &mut empty.location else {
            panic!("a frame")
        };
        *length = 0;
        let downloads = bucket.downloads().len();

        let fetched = fetch(std::slice::from_ref(&empty)).unwrap();

        let (_, _, _, error, _, traces) = read(&fetched.submission(0, &mut Inflater::new()));
        assert!(error.is_some_and(|error| error.contains("unreadable in memory/packs/")) && traces.is_empty());
        assert_eq!(bucket.downloads().len(), downloads);
    }

    #[test]
    fn one_submission_of_a_bucket_is_not_read_on_its_own() {
        let (bucket, _, listed) = in_one_remote_pack();
        let downloads = bucket.downloads().len();

        let (_, _, _, error, _, traces) = read(&listed[2].read(&mut Inflater::new()));

        assert!(error.is_some_and(|error| error.contains("a bucket is read in batches")) && traces.is_empty());
        assert_eq!(bucket.downloads().len(), downloads);
        // Its file is: that fails when the download does.
        assert_eq!(listed[2].file_bytes().unwrap(), submissions()[0].1);
        bucket.fail_after(Some(0));
        assert!(listed[2].file_bytes().is_err());
    }

    #[test]
    fn frames_that_are_not_one_batch_are_refused() {
        let (_, _, listed) = in_one_remote_pack();
        let apart = [listed[0].clone(), listed[2].clone()];
        assert_eq!(fetch(&apart).err().expect("not a batch").kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    #[ignore = "reads a real bucket: set TRACE_PACK_TEST_REMOTE to <rclone remote>:<bucket>"]
    fn provider_gives_the_newest_submissions_of_the_archive_in_batches() {
        let listed = list_remote(Arc::new(provider()), None).unwrap();
        // Each once, newest first.
        assert!(listed.windows(2).all(|pair| pair[0].key > pair[1].key));

        // The three newest batches: each frame that comes is the submission its index names.
        let mut read = 0;
        for batch in batches(&listed).into_iter().take(3) {
            let fetched = fetch(&listed[batch.clone()]).unwrap();
            for index in 0..batch.len() {
                let file = fetched
                    .file_bytes(index)
                    .unwrap_or_else(|message| panic!("{}: {message}", listed[batch.start + index].key));
                assert!(!file.is_empty());
                read += 1;
            }
        }
        assert!(read > 3, "{read} submissions in three batches: neighbouring frames come together");
    }

    #[test]
    fn a_kept_index_is_not_asked_for_again_until_its_pack_is_written_again() {
        let scratch = Scratchpad::new("kept-indexes");
        let indexes = scratch.0.join("indexes");
        let files = submissions();
        let (older, _) = pack_of(&files[..2], &options());
        let (newer, _) = pack_of(&files[2..], &options());
        let bucket = Arc::new(MemoryBucket::new());
        bucket.put("packs/2026/11/08/18-x.pack", older);
        bucket.put("packs/2026/12/01/00-y.pack", newer);
        // Something else in the directory, which is not the listing's to remove.
        scratch.write("indexes/notes.txt", b"mine");
        let keys = |listed: &[StoredSubmission]| listed.iter().map(|stored| stored.key.clone()).collect::<Vec<_>>();
        let kept = || {
            let names = std::fs::read_dir(&indexes)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.filter(|name| name.ends_with(".packindex")).collect();
            names.sort();
            names
        };

        let first = list_remote(bucket.clone(), Some(&indexes)).unwrap();
        let asked = bucket.downloads().len();
        assert_eq!((keys(&first).len(), kept().len()), (3, 2));

        // Listed again: nothing is asked of the bucket but its listing.
        let again = list_remote(bucket.clone(), Some(&indexes)).unwrap();
        assert_eq!((keys(&again), bucket.downloads().len()), (keys(&first), asked));
        // And what is listed reads as before.
        let mut inflater = Inflater::new();
        assert_eq!(
            read(&fetch(&again[..1]).unwrap().submission(0, &mut inflater)),
            read(&fetch(&first[..1]).unwrap().submission(0, &mut inflater))
        );
        let asked = bucket.downloads().len();

        // The older pack without its older submission, under its key: its index is read again,
        // the other pack's is not, and the index it had is gone.
        let before = kept();
        let (rewritten, _) = pack_of(&files[1..2], &options());
        bucket.put("packs/2026/11/08/18-x.pack", rewritten.clone());
        let now = list_remote(bucket.clone(), Some(&indexes)).unwrap();
        assert_eq!(keys(&now), keys(&first)[..2]);
        assert_eq!(bucket.downloads().len() - asked, 3);
        let after = kept();
        assert_eq!(after.len(), 2);
        assert_eq!(after.iter().filter(|name| before.contains(name)).count(), 1);

        // A kept index that is damaged is read again, not believed.
        let asked = bucket.downloads().len();
        for name in &after {
            std::fs::write(indexes.join(name), b"not an index").unwrap();
        }
        assert_eq!(keys(&list_remote(bucket.clone(), Some(&indexes)).unwrap()), keys(&now));
        assert_eq!(bucket.downloads().len() - asked, 6);

        // A bucket that lists the older pack only: the newer one's index is not kept either.
        let smaller = Arc::new(MemoryBucket::new());
        smaller.put("packs/2026/11/08/18-x.pack", rewritten);
        assert_eq!(list_remote(smaller.clone(), Some(&indexes)).unwrap().len(), 1);
        assert_eq!((kept().len(), smaller.downloads().len()), (1, 0));

        // A bucket that lists no pack at all is likelier broken than emptied: what is kept stays.
        assert_eq!(list_remote(Arc::new(MemoryBucket::new()), Some(&indexes)).unwrap().len(), 0);
        assert_eq!(kept().len(), 1);
        assert!(scratch.0.join("indexes/notes.txt").exists());
    }

    #[test]
    fn a_submission_keeps_its_fingerprint_wherever_its_pack_is_and_loses_it_when_it_changes() {
        let scratch = Scratchpad::new("fingerprints");
        let (_, packed) = both(&scratch);
        let (bucket, _, in_one_pack) = in_one_remote_pack();
        let fingerprints = |listed: &[StoredSubmission]| {
            listed
                .iter()
                .map(|stored| (stored.key.clone(), stored.fingerprint().expect("a frame has one")))
                .collect::<Vec<_>>()
        };

        // Two packs on disk, one pack in a bucket: the same submissions.
        let known = fingerprints(&list(&packed).unwrap());
        assert_eq!(fingerprints(&in_one_pack), known);
        // Each is its own.
        let distinct: HashSet<&Fingerprint> = known.iter().map(|(_, fingerprint)| fingerprint).collect();
        assert_eq!(distinct.len(), 3);

        // The oldest submission with another export under its name.
        let mut changed = submissions();
        changed[0].1 = file(&export_string(&trace(8.5)));
        let (pack, _) = pack_of(&changed, &options());
        bucket.put("packs/2026/12/01/00-x.pack", pack);
        let now = fingerprints(&list_remote(bucket.clone(), None).unwrap());
        assert_eq!(now[..2], known[..2]);
        assert_ne!(now[2], known[2]);

        // The same exports sent by another contributor, received at another time: each is a
        // part of what a tool reads of a submission.
        for (was, is) in [("c0ffee", "decaf0"), ("2026-11-08T18:00:00Z", "2026-11-09T18:00:00Z")] {
            let mut other = submissions();
            other[0].1 = String::from_utf8(other[0].1.clone()).unwrap().replace(was, is).into_bytes();
            let (pack, _) = pack_of(&other, &options());
            bucket.put("packs/2026/12/01/00-x.pack", pack);
            let now = fingerprints(&list_remote(bucket.clone(), None).unwrap());
            assert_eq!(now[..2], known[..2], "{is}");
            assert_ne!(now[2], known[2], "{is}");
        }
    }

    /// The fingerprint is what a tool keeps its work under, so what is read has to be what it
    /// is the fingerprint of.
    #[test]
    fn a_frame_that_does_not_read_as_what_the_index_lists_is_an_unreadable_submission() {
        let (_, _, listed) = in_one_remote_pack();
        let mut inflater = Inflater::new();
        // As listed, it reads.
        let fetched = fetch(&listed[1..2]).unwrap();
        assert_eq!(read(&fetched.submission(0, &mut inflater)).5.len(), 1);

        // The same frame under an index that lists something else for it.
        let mut mislisted = listed[1].clone();
        let Location::Frame { content, .. } = &mut mislisted.location else {
            panic!("a frame")
        };
        content[0] ^= 1;
        let fetched = fetch(std::slice::from_ref(&mislisted)).unwrap();
        let (_, _, _, error, _, traces) = read(&fetched.submission(0, &mut inflater));
        assert!(
            error.as_ref().is_some_and(|error| error.contains("is not what the pack's index lists")),
            "{error:?}"
        );
        assert!(traces.is_empty());
    }

    /// The check passes every frame the packer writes: an export in the value encoding, one
    /// kept as it was inflated, several exports in one submission, and a file kept whole.
    #[test]
    fn every_kind_of_frame_reads_as_its_index_lists_it() {
        use crate::pack::PackOptions;
        use crate::record::Encoding::{Exact, Raw, Value};
        let scratch = Scratchpad::new("kinds");
        let two_exports = format!("{} {}", export_string(&trace(7.370141)), export_string(&trace(1.25)));
        let files = vec![
            ("2026-11/2026-11-08_180000Z_one.json", file(&export_string(&trace(7.370141)))),
            ("2026-11/2026-11-08_190000Z_two.json", file(&two_exports)),
            ("2026-11/2026-11-08_200000Z_whole.json", file("!QuestieTrace:1!broken!End:QuestieTrace:1!")),
        ];
        for (name, bytes) in &files {
            scratch.write(&format!("checkout/submissions/{name}"), bytes);
        }
        let from_files = list(&scratch.0.join("checkout")).unwrap();
        let mut inflater = Inflater::new();

        for (value_encoding, kinds) in [
            (true, [vec![Raw], vec![Value, Value], vec![Value]]),
            (false, [vec![Raw], vec![Exact, Exact], vec![Exact]]),
        ] {
            let options = PackOptions { value_encoding, ..options() };
            let (pack, _) = pack_of(&files, &options);
            let directory = format!("packed-{value_encoding}");
            scratch.write(&format!("{directory}/packs/2026/11/08/20-x.pack"), &pack);
            let from_packs = list(&scratch.0.join(&directory)).unwrap();
            // Newest first, each held as the test says.
            let held: Vec<Vec<_>> = from_packs
                .iter()
                .map(|stored| {
                    let reader = PackReader::open(&pack).unwrap();
                    let entry = reader.entries().iter().find(|entry| entry.name == stored.key).unwrap();
                    entry.exports.iter().map(|(encoding, _)| *encoding).collect()
                })
                .collect();
            assert_eq!(held, kinds);

            for (file, frame) in from_files.iter().zip(&from_packs) {
                let (from_file, from_frame) = (read(&file.read(&mut inflater)), read(&frame.read(&mut inflater)));
                // The same errors, of which none is the check's, and as many traces.
                assert_eq!(
                    (&from_frame.3, &from_frame.4, from_frame.5.len()),
                    (&from_file.3, &from_file.4, from_file.5.len()),
                    "{}",
                    frame.key
                );
            }
        }
        // The two that inflate were read: one trace, and two.
        let traces: Vec<usize> = from_files.iter().map(|file| read(&file.read(&mut inflater)).5.len()).collect();
        assert_eq!(traces, [0, 2, 1]);
    }

    #[test]
    fn a_file_keeps_its_fingerprint_until_it_is_written_again() {
        let scratch = Scratchpad::new("file-fingerprints");
        let (checkout, _) = both(&scratch);
        let fingerprints = || list(&checkout).unwrap().iter().map(StoredSubmission::fingerprint).collect::<Vec<_>>();
        let before = fingerprints();
        assert!(before.iter().all(Option::is_some));
        assert_eq!(fingerprints(), before);

        // The oldest one, written again as it was at another time: the others are untouched.
        let (name, mut bytes) = submissions().swap_remove(0);
        let path = scratch.0.join(format!("checkout/submissions/{name}"));
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        let set_written = |time: std::time::SystemTime| File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        set_written(written + std::time::Duration::from_secs(60));
        let later = fingerprints();
        assert_eq!(later[..2], before[..2]);
        assert_ne!(later[2], before[2]);

        // Longer by a byte, with the time it had at first.
        bytes.push(b'\n');
        std::fs::write(&path, &bytes).unwrap();
        set_written(written);
        let longer = fingerprints();
        assert_ne!(longer[2], before[2]);
        assert_ne!(longer[2], later[2]);

        // A file that is gone has none.
        let gone = StoredSubmission::file(name.to_owned(), scratch.0.join("nowhere.json"));
        assert_eq!(gone.fingerprint(), None);
    }

    #[test]
    fn a_directory_that_is_not_one_of_the_two_is_refused() {
        let scratch = Scratchpad::new("neither");
        assert!(list(&scratch.0).is_err());

        // Both: which one a tool reads must not depend on which it looks for first.
        let (checkout, _) = both(&scratch);
        scratch.write("checkout/packs/a.pack", b"x");
        assert_eq!(list(&checkout).unwrap_err().kind(), io::ErrorKind::InvalidInput);

        // A pack that does not open fails the listing: part of an archive is not the archive.
        let scratch = Scratchpad::new("bad-pack");
        scratch.write("packs/a.pack", b"not a pack");
        assert!(list(&scratch.0).unwrap_err().to_string().contains("a.pack"));
    }
}
