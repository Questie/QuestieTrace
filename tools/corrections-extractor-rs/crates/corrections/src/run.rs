//! A run of the extraction, in two steps with the observation store between them.
//!
//! 1. **Observe** what the store lacks. The archive is listed, and each of its submissions that
//!    has no entry in the store is read, decoded and observed on worker threads, a batch at a
//!    time (neighbouring frames of a pack in one read), and its observations are kept. What is
//!    observed in a submission depends on that submission alone, so this step takes them in any
//!    order, and a run that stops goes on where it was. Nothing read from a bucket is written to
//!    disk: only what was observed is.
//! 2. **Replay** the store. The stored submissions are folded newest first, so of each session
//!    only the first copy met (the newest, so the most complete) is used: exports are cumulative,
//!    and one session shows up in many submissions. Then the fold is merged and written out.
//!
//! A run without the archive (`--offline`) is the second step alone, over the archive as it was
//! last listed. A change to a merge or a writer needs no more than that. A change to what is
//! observed gives the store another version, which starts empty (`corrections_observe`).

use crate::accumulator::Accumulator;
use crate::finalize::{finalize, Bundle, ItemMissingFromCsv};
use crate::lua::iso_timestamp;
use crate::merge::blocked_contributors::blocked_contributor;
use crate::merge::unofficial::unofficial_reasons;
use crate::parquet_export::{ParquetExport, Status};
use crate::pipeline::process_in_order;
use crate::store::{self, Reader, Store};
use corrections_observe::submission::{observe_submission, ObservedSubmission};
use corrections_observe::OBSERVER_VERSION;
use serde::Serialize;
use std::collections::HashSet;
use std::ops::{ControlFlow, Range};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use trace_data::source::in_sample;
use trace_data::{Arena, Inflater, SessionKey};
use trace_pack::source::{self, Archive, Fingerprint, StoredSubmission};

pub struct Options {
    /// Where the submissions are read from. None for a run without the archive: its output is
    /// made of what the store holds of the archive as it was last listed.
    pub archive: Option<Archive>,
    /// The observation store: the directory in which what is observed is kept between runs.
    pub store: PathBuf,
    pub output: PathBuf,
    /// Only this percentage of submissions, the same ones every run.
    pub sample_percent: Option<f64>,
    /// Worker threads reading and observing submissions, and reading the store.
    pub threads: usize,
    /// Log approximately how much memory the fold holds per field.
    pub stats: bool,
    /// Where the fold's observations are written while the run lasts: a directory that does not
    /// exist or is empty, removed when the run ends.
    pub spill_dir: PathBuf,
    /// Bytes of a field's observations merged at a time ([`crate::spilled::SEGMENT_BYTES`]).
    pub segment_bytes: u64,
    /// Where what was observed in every replayed session is written as Parquet; None for nowhere.
    pub parquet: Option<PathBuf>,
}

/// meta.json: what a run read. Field names and order are those of the TS tool.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub session_count: usize,
    /// Submissions that could be read.
    pub submission_count: usize,
    /// Exports decoded from those submissions; a submission may hold several.
    pub export_count: usize,
    /// Submission files, relative to submissions/, that could not be read.
    pub skipped_files: Vec<SkippedFile>,
    /// Submission files of which only some exports could be decoded.
    pub partial_files: Vec<PartialFile>,
    /// Submissions left out for an NPC or object only an unofficial server has, with who sent them.
    pub unofficial_files: Vec<UnofficialFile>,
    /// Session copies skipped because a newer copy was already folded in.
    pub duplicate_sessions_skipped: usize,
    /// Exported items and the locales whose ItemSparse CSV (merge/resources) has no name for them:
    /// the CSVs may need an update. Ascending.
    pub items_missing_from_csv: Vec<ItemMissingFromCsv>,
    pub generated_at: String,
}

/// A submission left out because it was sent from an unofficial server.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct UnofficialFile {
    pub name: String,
    pub contributor: Option<String>,
    pub reasons: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct SkippedFile {
    pub name: String,
    pub error: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PartialFile {
    pub name: String,
    pub dropped_exports: Vec<String>,
}

/// Why a batch of submissions could not be observed. Each ends the run.
enum BatchFailure {
    /// The batch could not be downloaded, with the reason.
    Download(String),
    /// Observing the submission with this key panicked.
    Observing(String),
    /// What was observed could not be made into an entry of the store.
    Store(String),
}

/// One submission of the archive, with what tells that it is still the same one.
struct Listed {
    file: StoredSubmission,
    fingerprint: Option<Fingerprint>,
}

/// What was observed in one submission, as it goes into the store.
struct Entry {
    name: String,
    fingerprint: Option<Fingerprint>,
    /// The submission could not be read: a run with the archive reads it again.
    unreadable: bool,
    packed: Vec<u8>,
}

/// Reads a batch of the listing and observes each of its submissions.
fn observe_batch(
    batch: &[StoredSubmission],
    fingerprints: &[Option<Fingerprint>],
    inflater: &mut Inflater,
    arena: &mut Arena,
) -> Result<Vec<Entry>, BatchFailure> {
    let fetched = source::fetch(batch).map_err(|error| BatchFailure::Download(error.to_string()))?;
    let mut entries = Vec::with_capacity(batch.len());
    for (index, file) in batch.iter().enumerate() {
        // Caught here to name the submission: the batch holds many. The run ends either way.
        let observed = catch_unwind(AssertUnwindSafe(|| observe_submission(fetched.submission(index, inflater), inflater, arena)));
        let observed = observed.map_err(|_| BatchFailure::Observing(file.key.clone()))?;
        entries.push(Entry {
            name: file.key.clone(),
            fingerprint: fingerprints[index],
            unreadable: observed.error.is_some(),
            packed: store::pack(&observed).map_err(BatchFailure::Store)?,
        });
    }
    Ok(entries)
}

/// Submissions each worker may be past the thread that takes its results: enough that a large
/// submission rarely holds the others up, few enough that results do not pile up.
const AHEAD_PER_THREAD: usize = 4;

/// How many batches the workers together may be ahead: [`AHEAD_PER_THREAD`] submissions each, in
/// batches of the listing's mean size, and no less than a batch for each worker.
fn batches_ahead(threads: usize, batches: usize, submissions: usize) -> usize {
    (threads * AHEAD_PER_THREAD * batches).div_ceil(submissions.max(1)).max(threads)
}

const PROGRESS_EVERY: usize = 2000;

/// Whether `done`, which was `before`, is worth a line of progress.
fn progress_due(before: usize, done: usize, of: usize) -> bool {
    done / PROGRESS_EVERY > before / PROGRESS_EVERY || done == of
}

/// Step 1: observes the submissions of `listed` that the store has no entry for, or is to read
/// again, and keeps what was observed.
fn observe_new(options: &Options, archive: &Archive, store: &mut Store, listed: &[Listed], log: &dyn Fn(&str)) -> Result<(), String> {
    let (observed, again) = (store.observed()?, store.to_read_again()?);
    let new: Vec<&Listed> = listed
        .iter()
        .filter(|listed| !observed.contains(&listed.file.key) || again.contains(&listed.file.key))
        .collect();
    log(&format!(
        "{} submission(s) already observed, {} to observe",
        listed.len() - new.len(),
        new.len()
    ));
    if new.is_empty() {
        return Ok(());
    }
    let files: Vec<StoredSubmission> = new.iter().map(|listed| listed.file.clone()).collect();
    let fingerprints: Vec<Option<Fingerprint>> = new.iter().map(|listed| listed.fingerprint).collect();

    let started = Instant::now();
    let threads = options.threads.max(1);
    let batches = source::batches(&files);
    let mut failure = None;
    let mut done = 0;
    let observing = process_in_order(
        &batches,
        threads,
        batches_ahead(threads, batches.len(), files.len()),
        || (Inflater::new(), Arena::new()),
        |(inflater, arena), batch| observe_batch(&files[batch.clone()], &fingerprints[batch.clone()], inflater, arena),
        |_, entries| {
            let kept = entries.and_then(|entries| {
                let before = done;
                done += entries.len();
                let kept = entries
                    .iter()
                    .try_for_each(|entry| store.put(&entry.name, entry.fingerprint, entry.unreadable, &entry.packed));
                if progress_due(before, done, files.len()) {
                    log(&format!("[{done}/{}] submissions observed", files.len()));
                }
                kept.map_err(BatchFailure::Store)
            });
            match kept {
                Ok(()) => ControlFlow::Continue(()),
                Err(error) => {
                    failure = Some(error);
                    ControlFlow::Break(())
                }
            }
        },
    );
    // What was observed until here is kept: the next run goes on from it.
    store.commit()?;
    // An observer error aborts the run, keeping the previous output (as the TS tool does).
    let failed_observing = |key: &str| format!("Observing {key} failed (see the panic above); keeping the previous output");
    match (observing, failure) {
        (_, Some(BatchFailure::Observing(key))) => return Err(failed_observing(&key)),
        // What the batch holds would be missing from an output that looks complete.
        (_, Some(BatchFailure::Download(error))) => return Err(format!("Reading {archive} failed: {error}; keeping the previous output")),
        (_, Some(BatchFailure::Store(error))) => return Err(format!("{error}; keeping the previous output")),
        // A panic outside any one submission, in a batch that starts at this one.
        (Err(index), None) => return Err(failed_observing(&files[batches[index].start].key)),
        (Ok(()), None) => {}
    }
    log(&format!("Observed {} submission(s) in {:.1}s", files.len(), started.elapsed().as_secs_f64()));
    Ok(())
}

/// What the fold tallies besides the accumulator.
#[derive(Default)]
struct Tally {
    submission_count: usize,
    export_count: usize,
    skipped_files: Vec<SkippedFile>,
    partial_files: Vec<PartialFile>,
    unofficial_files: Vec<UnofficialFile>,
    duplicates: usize,
}

/// Marks the sessions of a submission that is left out as used, so that a copy of one in another
/// submission is not folded either: an export taken earlier in the session may not hold the
/// unofficial id yet.
fn keep_copies_out(submission: &ObservedSubmission, used: &mut HashSet<SessionKey>) {
    used.extend(submission.sessions.iter().filter_map(|session| session.key));
}

/// Hands every session of a submission that is left out to the export.
fn export_left_out(export: &mut Option<ParquetExport>, name: &str, rank: usize, submission: &ObservedSubmission, status: Status) {
    if let Some(export) = export {
        for (idx, session) in submission.sessions.iter().enumerate() {
            export.session(name, rank, idx, session.key, status, session.staged.as_ref());
        }
    }
}

/// Folds what was observed in the submission `name`, the `rank`th newest. `used` holds the
/// sessions folded from newer submissions: a copy of one of them is skipped.
fn fold(
    name: &str,
    rank: usize,
    submission: ObservedSubmission,
    acc: &mut Accumulator,
    tally: &mut Tally,
    used: &mut HashSet<SessionKey>,
    export: &mut Option<ParquetExport>,
) -> spill::Result<()> {
    if let Some(error) = submission.error {
        tally.skipped_files.push(SkippedFile { name: name.to_owned(), error });
        return Ok(());
    }
    if let Some((contributor, reasons)) = unofficial_reasons(&submission) {
        tally.unofficial_files.push(UnofficialFile {
            name: name.to_owned(),
            contributor,
            reasons,
        });
        export_left_out(export, name, rank, &submission, Status::Unofficial);
        keep_copies_out(&submission, used);
        return Ok(());
    }
    if let Some(contributor) = blocked_contributor(&submission) {
        tally.unofficial_files.push(UnofficialFile {
            name: name.to_owned(),
            contributor: Some(contributor),
            reasons: vec!["blocked contributor".to_owned()],
        });
        export_left_out(export, name, rank, &submission, Status::Blocked);
        keep_copies_out(&submission, used);
        return Ok(());
    }
    tally.submission_count += 1;
    tally.export_count += submission.export_count;
    if !submission.dropped_exports.is_empty() {
        tally.partial_files.push(PartialFile {
            name: name.to_owned(),
            dropped_exports: submission.dropped_exports,
        });
    }
    for (idx, session) in submission.sessions.into_iter().enumerate() {
        if session.repeated || session.key.is_some_and(|key| !used.insert(key)) {
            tally.duplicates += 1;
            if let Some(export) = export {
                export.session(name, rank, idx, session.key, Status::Duplicate, session.staged.as_ref());
            }
            continue;
        }
        if let Some(export) = export {
            export.session(name, rank, idx, session.key, Status::Used, session.staged.as_ref());
        }
        if let Some(staged) = session.staged {
            acc.add(staged)?;
        }
    }
    Ok(())
}

/// How many stored submissions a worker reads at a time for the fold.
const REPLAY_CHUNK: usize = 16;

/// Reads the stored observations of the submissions `names`, in order.
fn read_stored(reader: &Result<Reader, String>, names: &[String]) -> Result<Vec<ObservedSubmission>, String> {
    let reader = reader.as_ref().map_err(Clone::clone)?;
    names
        .iter()
        .map(|name| reader.get(name)?.ok_or_else(|| format!("The observation store has no entry for {name}")))
        .collect()
}

/// Runs the extraction and writes every output file; meta.json last, as the mark of a complete run.
pub fn run(options: &Options, log: &dyn Fn(&str)) -> Result<Meta, String> {
    run_as(options, OBSERVER_VERSION, log)
}

/// [`run`] as the observer `version`, whose observations the store keeps apart.
fn run_as(options: &Options, version: &str, log: &dyn Fn(&str)) -> Result<Meta, String> {
    let mut store = Store::open(&options.store, version)?;
    log(&format!("Observation store: {}", store.path().display()));
    let sampled = |name: &str| options.sample_percent.is_none_or(|percent| in_sample(name, percent));
    // The submissions the output is made of, newest first.
    let names: Vec<String> = match &options.archive {
        Some(archive) => {
            // The indexes of a bucket's packs are kept beside what was observed.
            let files = archive.list_keeping_indexes(&options.store.join("pack-indexes")).map_err(|e| match archive {
                Archive::Directory(directory) => format!("{} has no readable submissions directory: {e}", directory.display()),
                Archive::Bucket(_) => format!("The packs of {archive} could not be listed: {e}"),
            })?;
            // An empty listing is far likelier a broken source than an emptied archive: the store
            // keeps what it has.
            if files.is_empty() {
                return Err("The source lists no submissions; keeping the previous output".into());
            }
            let listed: Vec<Listed> = files
                .into_iter()
                .map(|file| Listed {
                    fingerprint: file.fingerprint(),
                    file,
                })
                .collect();
            store.record_listing(&archive.to_string(), listed.iter().map(|listed| (listed.file.key.as_str(), listed.fingerprint)))?;
            let listed: Vec<Listed> = listed.into_iter().filter(|listed| sampled(&listed.file.key)).collect();
            if listed.is_empty() {
                return Err("The source lists no submissions; keeping the previous output".into());
            }
            log(&format!("{} submission(s) to read", listed.len()));
            observe_new(options, archive, &mut store, &listed, log)?;
            listed.into_iter().map(|listed| listed.file.key).collect()
        }
        None => {
            let listed = store.listed()?;
            let Some(listing) = store.last_listing()?.filter(|_| !listed.is_empty()) else {
                return Err(format!(
                    "The observation store {} holds no listing of the archive: run once with the archive; keeping the previous output",
                    store.path().display()
                ));
            };
            let names: Vec<String> = listed.into_iter().filter(|name| sampled(name)).collect();
            let observed = store.observed()?;
            let lacking = names.iter().filter(|name| !observed.contains(*name)).count();
            if names.is_empty() || lacking > 0 {
                return Err(format!(
                    "The observation store {} lacks {lacking} of the {} submission(s) to replay: the last run with the archive read a smaller sample, or did not finish. Run with the archive; keeping the previous output",
                    store.path().display(),
                    names.len()
                ));
            }
            log(&format!(
                "{} submission(s) to replay, as {} was listed at {}",
                names.len(),
                listing.archive,
                iso_timestamp(listing.at_unix_millis)
            ));
            names
        }
    };

    if let Some(dir) = options.parquet.as_deref() {
        refuse_parquet_inside_spill(dir, &options.spill_dir)?;
    }
    let spill = SpillDir::create(&options.spill_dir)?;
    let written = options
        .parquet
        .as_deref()
        .map(|dir| {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("Creating {} failed: {e}", dir.display()))
                .and_then(|()| ParquetExport::create(dir))
        })
        .transpose()
        .and_then(|mut export| {
            let (bundle, meta) = replay(options, store.path(), &names, &spill.path, &mut export, log)?;
            write_outputs(&options.output, &bundle, &meta).map_err(|e| format!("Writing {} failed: {e}", options.output.display()))?;
            if let Some(export) = export {
                let dir = export
                    .finish()
                    .map_err(|e| format!("The output was written, but the parquet export failed: {e}"))?;
                log(&format!("Wrote the observations as parquet to {}", dir.display()));
            }
            Ok(meta)
        });
    // What the run wrote is complete either way; the spill directory only held its observations.
    if let Err(error) = spill.remove() {
        log(&format!("WARNING: {error}. Remove it before the next run."));
    }
    // What other observer versions observed goes once it is of no more use. Not after a run
    // that failed: what it leaves is as it was.
    if written.is_ok() {
        let days = store::KEPT_UNUSED.as_secs() / 86_400;
        match store.remove_unused() {
            Ok(others) => {
                for file in &others.removed {
                    log(&format!("Removed {file} from the observation store: no run used it for {days} days"));
                }
                if others.kept > 0 {
                    log(&format!(
                        "The observation store keeps what {} other observer version(s) observed, {} MB: the one used last, and any a run used in the last {days} days",
                        others.kept,
                        others.kept_bytes / 1_000_000
                    ));
                }
            }
            Err(error) => log(&format!("WARNING: {error}")),
        }
    }
    written
}

/// Step 2: folds the stored observations of the submissions `names`, newest first, then merges
/// and renders the output. The fold's observations go to logs in `spill_dir`.
fn replay(
    options: &Options,
    store: &Path,
    names: &[String],
    spill_dir: &Path,
    export: &mut Option<ParquetExport>,
    log: &dyn Fn(&str),
) -> Result<(Bundle, Meta), String> {
    let spill_failed = |error: spill::Error| format!("The observations in {} could not be written or read back: {error:#}", spill_dir.display());
    let mut acc = Accumulator::create(spill_dir, options.segment_bytes).map_err(spill_failed)?;
    let mut tally = Tally::default();
    let mut used = HashSet::new();
    let started = Instant::now();
    let mut folding = std::time::Duration::ZERO;
    let mut fold_error = None;
    let mut read_error = None;
    let mut done = 0;
    let threads = options.threads.max(1);
    let chunks: Vec<Range<usize>> = (0..names.len())
        .step_by(REPLAY_CHUNK)
        .map(|start| start..(start + REPLAY_CHUNK).min(names.len()))
        .collect();
    let replayed = process_in_order(
        &chunks,
        threads,
        batches_ahead(threads, chunks.len(), names.len()),
        || Reader::open(store),
        |reader, chunk| read_stored(reader, &names[chunk.clone()]),
        |index, stored| {
            let stored = match stored {
                Ok(stored) => stored,
                Err(error) => {
                    read_error = Some(error);
                    return ControlFlow::Break(());
                }
            };
            let fold_started = Instant::now();
            let before = done;
            done += stored.len();
            let start = chunks[index].start;
            let folded = names[chunks[index].clone()]
                .iter()
                .zip(stored)
                .enumerate()
                .try_for_each(|(i, (name, submission))| fold(name, start + i, submission, &mut acc, &mut tally, &mut used, export));
            folding += fold_started.elapsed();
            if progress_due(before, done, names.len()) {
                log(&format!("[{done}/{}] submissions replayed", names.len()));
            }
            if let Some(error) = export.as_ref().and_then(ParquetExport::error) {
                read_error = Some(error.to_owned());
                return ControlFlow::Break(());
            }
            match folded {
                Ok(()) => ControlFlow::Continue(()),
                // A disk that is full stays full: the run stops here and fails below.
                Err(error) => {
                    fold_error = Some(error);
                    ControlFlow::Break(())
                }
            }
        },
    );
    if let Some(error) = read_error {
        return Err(format!("{error}; keeping the previous output"));
    }
    if let Err(index) = replayed {
        return Err(format!(
            "Replaying {} failed (see the panic above); keeping the previous output",
            names[chunks[index].start]
        ));
    }
    if let Some(error) = fold_error {
        return Err(spill_failed(error));
    }
    log(&format!("Folding took {:.1}s of that", folding.as_secs_f64()));
    log(&format!("Replayed in {:.1}s", started.elapsed().as_secs_f64()));
    if tally.submission_count == 0 {
        return Err("No submission could be loaded; keeping the previous output".into());
    }
    if options.stats {
        let memory = acc.memory_report();
        let total: usize = memory.iter().map(|line| line.bytes).sum();
        log(&format!("Fold holds about {} MB in memory:", total / 1_000_000));
        for line in memory.iter().filter(|line| line.bytes > 0) {
            log(&format!("  {:>8} MB {:>12} rows  {}", line.bytes / 1_000_000, line.rows, line.field));
        }
        let disk = acc.disk_report();
        let total: usize = disk.iter().map(|line| line.bytes).sum();
        log(&format!("and {} MB of observations on disk:", total / 1_000_000));
        for line in disk.iter().filter(|line| line.bytes > 0) {
            log(&format!("  {:>8} MB {:>12} rows  {}", line.bytes / 1_000_000, line.rows, line.field));
        }
    }

    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default();
    let generated_at = iso_timestamp(millis);
    let finalize_started = Instant::now();
    let session_count = acc.session_count();
    let bundle = finalize(acc, tally.submission_count, &generated_at).map_err(spill_failed)?;
    log(&format!("Finalized in {:.1}s", finalize_started.elapsed().as_secs_f64()));
    let meta = Meta {
        session_count,
        submission_count: tally.submission_count,
        export_count: tally.export_count,
        skipped_files: tally.skipped_files,
        partial_files: tally.partial_files,
        unofficial_files: tally.unofficial_files,
        duplicate_sessions_skipped: tally.duplicates,
        items_missing_from_csv: bundle.items_missing_from_csv.clone(),
        generated_at,
    };
    Ok((bundle, meta))
}

/// `path` with its symlinks resolved as far as it exists.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut rest = Vec::new();
    let mut base = absolute.as_path();
    loop {
        if let Ok(real) = base.canonicalize() {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (base.file_name(), base.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                base = parent;
            }
            _ => return absolute,
        }
    }
}

/// The spill directory is emptied and removed with the run, so Parquet files must not live in it.
fn refuse_parquet_inside_spill(parquet: &Path, spill: &Path) -> Result<(), String> {
    if resolved(parquet).starts_with(resolved(spill)) {
        return Err(format!(
            "--parquet {} is the spill directory {} or inside it: choose another",
            parquet.display(),
            spill.display()
        ));
    }
    Ok(())
}

/// Marks a spill directory as the extractor's: what is in it is only ever its own observations.
const SPILL_MARKER: &str = ".corrections-extractor-spill";

/// The directory the fold's logs go to while a run lasts. Its contents are removed when the run
/// ends, and the directory too if the run made it.
struct SpillDir {
    path: PathBuf,
    made: bool,
}

impl SpillDir {
    /// Takes an empty directory, makes a missing one, and clears one a stopped run left (it holds
    /// [`SPILL_MARKER`]). Anything else in it is not the extractor's to delete: refused.
    fn create(path: &Path) -> Result<SpillDir, String> {
        let made = match std::fs::read_dir(path) {
            Ok(entries) => {
                let names: Vec<std::ffi::OsString> = entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<std::io::Result<_>>()
                    .map_err(|error| format!("Reading {} failed: {error}", path.display()))?;
                if !names.is_empty() && !names.iter().any(|name| name == SPILL_MARKER) {
                    return Err(format!(
                        "{} holds files that are not the extractor's: choose another --spill-dir, or empty it",
                        path.display()
                    ));
                }
                clear(path)?;
                false
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(path).map_err(|error| format!("Creating {} failed: {error}", path.display()))?;
                true
            }
            Err(error) => return Err(format!("Reading {} failed: {error}", path.display())),
        };
        let marker = path.join(SPILL_MARKER);
        std::fs::write(&marker, "The corrections extractor's observations while a run lasts; removed when it ends.\n")
            .map_err(|error| format!("Writing {} failed: {error}", marker.display()))?;
        Ok(SpillDir { path: path.to_owned(), made })
    }

    fn remove(self) -> Result<(), String> {
        clear(&self.path)?;
        if self.made {
            std::fs::remove_dir(&self.path).map_err(|error| format!("Removing {} failed: {error}", self.path.display()))?;
        }
        Ok(())
    }
}

/// Removes everything in `dir`, but not `dir` itself (it may be a mount point).
fn clear(dir: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("Clearing {} failed: {error}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path).map_err(failed)?;
        } else {
            std::fs::remove_file(&path).map_err(failed)?;
        }
    }
    Ok(())
}

/// WoW locale names; anything else from trace data could leave the output directory.
fn is_locale(locale: &str) -> bool {
    let b = locale.as_bytes();
    b.len() == 4 && b[..2].iter().all(u8::is_ascii_lowercase) && b[2..].iter().all(u8::is_ascii_uppercase)
}

fn write_outputs(dir: &Path, bundle: &Bundle, meta: &Meta) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    // meta.json marks a complete run: remove it until everything is written.
    let meta_path = dir.join("meta.json");
    if meta_path.exists() {
        std::fs::remove_file(&meta_path)?;
    }
    for (file_name, content) in &bundle.modules {
        std::fs::write(dir.join(file_name), content)?;
    }
    // Whole lookup directories are replaced, which also drops locales a previous run had.
    let staging = dir.join(".lookups-staging");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    for (dir_name, files) in &bundle.lookups {
        let target = staging.join(dir_name);
        std::fs::create_dir_all(&target)?;
        for (locale, content) in files {
            if is_locale(locale) {
                std::fs::write(target.join(format!("{locale}.lua")), content)?;
            }
        }
    }
    for (dir_name, _) in &bundle.lookups {
        let target = dir.join(dir_name);
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        std::fs::rename(staging.join(dir_name), &target)?;
    }
    std::fs::remove_dir_all(&staging)?;
    let mut json = serde_json::to_string_pretty(meta).map_err(std::io::Error::other)?;
    json.truncate(json.trim_end().len());
    std::fs::write(meta_path, json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{export_string, stream, TempDir};
    use serde_json::{json, Value as Json};
    use std::sync::Arc;
    use trace_pack::pack::{build_frame, PackOptions, PackWriter, Scratch};
    use trace_pack::remote::MemoryBucket;

    /// A session that names `quest_id` (above Classic's 9665, so it is exported) `title`.
    fn titled_session(started_at: f64, quest_id: i64, title: &str) -> Json {
        localized_session(started_at, "enUS", quest_id, title)
    }

    /// A session recorded with the `locale` client that names `quest_id` `title`.
    fn localized_session(started_at: f64, locale: &str, quest_id: i64, title: &str) -> Json {
        json!({
            "startedAt": started_at,
            "startedAtPrecise": started_at + 0.5,
            "events": [],
            "functions": {
                "GetLocale": { "player": stream([(0.0, json!(locale))]) },
                "GetQuestID": stream([(3.0, json!(quest_id))]),
                "GetTitleText": stream([(3.0, json!(title))]),
            },
        })
    }

    struct Checkout {
        dir: TempDir,
    }

    impl Checkout {
        fn new() -> Checkout {
            Checkout {
                dir: TempDir::new("trace-data"),
            }
        }

        /// Writes `submissions/<key>` holding `export_string`.
        fn submission(&self, key: &str, export_string: &str) -> &Self {
            self.write(key, json!({ "id": key, "export_string": export_string, "nickname": "never read" }))
        }

        fn write(&self, key: &str, submission: Json) -> &Self {
            let path = self.dir.0.join("submissions").join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, submission.to_string()).unwrap();
            self
        }

        /// A run with a store of its own, which starts empty: everything is observed.
        fn run(&self, output: &Path, threads: usize) -> Result<Meta, String> {
            let store = TempDir::new("store");
            run(&self.run_keeping(&store, output, threads), &|_| {})
        }

        /// A run of this checkout that keeps what it observes in `store`.
        fn run_keeping(&self, store: &TempDir, output: &Path, threads: usize) -> Options {
            Options {
                archive: Some(Archive::Directory(self.dir.0.clone())),
                store: store.0.clone(),
                output: output.to_owned(),
                sample_percent: None,
                threads,
                stats: false,
                spill_dir: self.dir.0.join("spill"),
                segment_bytes: crate::spilled::SEGMENT_BYTES,
                parquet: None,
            }
        }

        /// The file of the submission `key`.
        fn path(&self, key: &str) -> PathBuf {
            self.dir.0.join("submissions").join(key)
        }
    }

    /// Runs, and gives what the run logged with its result.
    fn run_logged(options: &Options) -> (Result<Meta, String>, Vec<String>) {
        let lines = std::cell::RefCell::new(Vec::new());
        let result = run(options, &|line| lines.borrow_mut().push(line.to_owned()));
        (result, lines.into_inner())
    }

    /// Sets when `path` was last written.
    fn set_written(path: &Path, time: SystemTime) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// Every file under `directory`, by its path under it. `generated_at` is when the run was
    /// made and differs between any two runs.
    fn output_files(directory: &Path) -> std::collections::BTreeMap<String, String> {
        fn walk(root: &Path, directory: &Path, found: &mut std::collections::BTreeMap<String, String>) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, found);
                } else {
                    let made_at = |line: &&str| line.contains("Generated at") || line.contains("generatedAt");
                    let content: Vec<String> = read(&path).lines().filter(|line| !made_at(line)).map(String::from).collect();
                    found.insert(path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), content.join("\n"));
                }
            }
        }
        let mut found = std::collections::BTreeMap::new();
        walk(directory, directory, &mut found);
        found
    }

    /// The extractor does not know whether it reads a checkout or packs: packs made from a
    /// checkout give the output the checkout gives, file for file.
    #[test]
    fn an_extraction_from_packs_writes_what_the_checkout_they_were_made_from_writes() {
        let checkout = Checkout::new();
        let old = export_string(&[titled_session(100.0, 96659, "Old Title")]);
        let new = export_string(&[titled_session(100.0, 96659, "New Title")]);
        let keys = [
            "2026-09/2026-09-01_000000Z_old.json",
            "2026-10/2026-10-01_000000Z_new.json",
            "2026-10/2026-10-02_000000Z_broken.json",
            "2026-10/2026-10-03_000000Z_partial.json",
        ];
        checkout
            .submission(keys[0], &old)
            .submission(keys[1], &format!("{new}\n{new}"))
            .submission(keys[2], "!QuestieTrace:1!abc$def!End:QuestieTrace:1!")
            .submission(keys[3], &format!("{}{}", &old[..40], export_string(&[titled_session(200.0, 96660, "Other")])));

        // The same four in two packs, in another order than their keys, one of them twice.
        let packed = TempDir::new("packed");
        let (mut scratch, options) = (Scratch::new(), PackOptions::default());
        for (pack, held) in [("a", &[keys[3], keys[0]][..]), ("b", &[keys[2], keys[1], keys[0]][..])] {
            let mut writer = PackWriter::new();
            for key in held {
                let file = std::fs::read(checkout.dir.0.join("submissions").join(key)).unwrap();
                writer.add(build_frame(key, &file, &options, &mut scratch).unwrap());
            }
            let path = packed.0.join(format!("packs/{pack}.pack"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, writer.finish(options.level).unwrap()).unwrap();
        }

        let (from_checkout, from_packs) = (TempDir::new("from-checkout"), TempDir::new("from-packs"));
        let meta = checkout.run(&from_checkout.0, 2).unwrap();
        let options = |archive: Archive, output: &TempDir| Options {
            archive: Some(archive),
            store: output.0.join("store"),
            output: output.0.join("output"),
            sample_percent: None,
            threads: 2,
            stats: false,
            spill_dir: packed.0.join("spill"),
            segment_bytes: crate::spilled::SEGMENT_BYTES,
            parquet: None,
        };
        let packed_meta = run(&options(Archive::Directory(packed.0.clone()), &from_packs), &|_| {}).unwrap();

        assert_eq!(
            (
                packed_meta.session_count,
                packed_meta.submission_count,
                packed_meta.export_count,
                packed_meta.duplicate_sessions_skipped
            ),
            (meta.session_count, meta.submission_count, meta.export_count, meta.duplicate_sessions_skipped)
        );
        assert_eq!(packed_meta.skipped_files.len(), 1);
        let (expected, written) = (output_files(&from_checkout.0), output_files(&from_packs.0.join("output")));
        assert!(expected.len() > 2, "{:?}", expected.keys());
        assert_eq!(written, expected);

        // And the same again from a bucket that holds the two packs.
        let bucket = Arc::new(MemoryBucket::new());
        for pack in ["packs/a.pack", "packs/b.pack"] {
            bucket.put(pack, std::fs::read(packed.0.join(pack)).unwrap());
        }
        let from_bucket = TempDir::new("from-bucket");
        let bucket_meta = run(&options(Archive::Bucket(bucket), &from_bucket), &|_| {}).unwrap();
        assert_eq!(bucket_meta.skipped_files.len(), 1);
        assert_eq!(output_files(&from_bucket.0.join("output")), expected);
    }

    /// Two packs in a bucket. The older holds one submission. The newer holds two, and its newer
    /// one exports the session of its older one again, under another title.
    fn bucket_of_two_packs() -> Arc<MemoryBucket> {
        let packs = [
            (
                OLDER_PACK,
                vec![("2026-10/2026-10-01_000000Z_s0.json", vec![titled_session(50.0, 96661, "Oldest")])],
            ),
            (
                NEWER_PACK,
                vec![
                    ("2026-10/2026-10-02_000000Z_s1.json", vec![titled_session(100.0, 96659, "Old Title")]),
                    (
                        "2026-10/2026-10-03_000000Z_s2.json",
                        vec![titled_session(100.0, 96659, "New Title"), titled_session(200.0, 96660, "Other")],
                    ),
                ],
            ),
        ];
        let bucket = Arc::new(MemoryBucket::new());
        for (pack, submissions) in packs {
            let exports: Vec<(&str, String)> = submissions.iter().map(|(key, sessions)| (*key, export_string(sessions))).collect();
            bucket.put(pack, pack_of(&exports));
        }
        bucket
    }

    const OLDER_PACK: &str = "packs/2026/10/01/00-x.pack";
    const NEWER_PACK: &str = "packs/2026/10/03/00-y.pack";

    /// A pack of submissions, each given by its key and its export string, oldest first.
    fn pack_of(submissions: &[(&str, String)]) -> Vec<u8> {
        let (mut scratch, options, mut writer) = (Scratch::new(), PackOptions::default(), PackWriter::new());
        for (key, export_string) in submissions {
            let file = json!({ "id": key, "export_string": export_string }).to_string();
            writer.add(build_frame(key, file.as_bytes(), &options, &mut scratch).unwrap());
        }
        writer.finish(options.level).unwrap()
    }

    /// The output of a run of `bucket` that has observed nothing of it before.
    fn observed_anew(bucket: &Arc<MemoryBucket>) -> std::collections::BTreeMap<String, String> {
        let directory = TempDir::new("bucket-anew");
        let options = bucket_run(bucket, &directory, 2);
        run(&options, &|_| {}).unwrap();
        output_files(&options.output)
    }

    /// A run of `bucket` with its store and its output in `directory`.
    fn bucket_run(bucket: &Arc<MemoryBucket>, directory: &TempDir, threads: usize) -> Options {
        Options {
            archive: Some(Archive::Bucket(bucket.clone())),
            store: directory.0.join("store"),
            output: directory.0.join("output"),
            sample_percent: None,
            threads,
            stats: false,
            spill_dir: directory.0.join("spill"),
            segment_bytes: crate::spilled::SEGMENT_BYTES,
            parquet: None,
        }
    }

    /// The two submissions of the newer pack come in one batch: its frames lie back to back.
    #[test]
    fn a_batch_is_folded_newest_first_like_the_listing() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-order"));
        let options = bucket_run(&bucket, &directory, 2);

        let meta = run(&options, &|_| {}).unwrap();

        let quests = read(&options.output.join("foreverQuestTraces.lua"));
        for title in ["New Title", "Other", "Oldest"] {
            assert!(quests.contains(title), "{title} is missing: {quests}");
        }
        // The older copy of the session both submissions hold is skipped.
        assert!(!quests.contains("Old Title"), "{quests}");
        assert_eq!((meta.submission_count, meta.session_count, meta.duplicate_sessions_skipped), (3, 3, 1));
    }

    /// How many of the downloads after the first `before` read submissions, and which packs
    /// the others, which read a pack's index, were of.
    fn reads_since(bucket: &Arc<MemoryBucket>, before: usize) -> (usize, Vec<String>) {
        let (mut submissions, mut indexes) = (0, std::collections::BTreeSet::new());
        for (pack, range) in &bucket.downloads()[before..] {
            let bytes = bucket.object(pack).expect("a pack that was downloaded");
            let frames = trace_pack::pack::PackReader::open(&bytes).unwrap();
            let holds = |entry: &trace_pack::pack::Entry| range.start <= entry.offset && entry.offset + entry.length <= range.end;
            if frames.entries().iter().any(holds) {
                submissions += 1;
            } else {
                indexes.insert(pack.clone());
            }
        }
        (submissions, indexes.into_iter().collect())
    }

    /// How many downloads listing `bucket` takes a run that kept no index of it.
    fn downloads_to_list(bucket: &Arc<MemoryBucket>) -> usize {
        let before = bucket.downloads().len();
        source::list_remote(bucket.clone(), None).unwrap();
        bucket.downloads().len() - before
    }

    #[test]
    fn a_download_that_fails_ends_the_run_and_keeps_the_previous_output_and_what_was_observed() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-run"));
        // One thread: the batches are read one after the other.
        let options = bucket_run(&bucket, &directory, 1);
        run(&options, &|_| {}).unwrap();
        let before = output_files(&options.output);
        let for_the_listing = downloads_to_list(&bucket);

        // A store that has observed nothing yet, as after a change to an observer. The listing
        // answers, and then no batch, or only the first.
        for batches_that_arrive in [0, 1] {
            let observed_nothing = TempDir::new("bucket-run-store");
            let options = Options {
                store: observed_nothing.0.clone(),
                ..bucket_run(&bucket, &directory, 1)
            };
            bucket.fail_after(Some(for_the_listing + batches_that_arrive));
            let error = run(&options, &|_| {}).unwrap_err();
            assert!(
                error.starts_with("Reading bucket memory failed: ") && error.ends_with("keeping the previous output"),
                "{error}"
            );
            assert_eq!(output_files(&options.output), before, "{batches_that_arrive} batch(es) arrived");

            // Neither the packs' indexes nor the batch that arrived are asked for again: the next
            // run reads the other batch.
            bucket.fail_after(None);
            let downloads = bucket.downloads().len();
            run(&options, &|_| {}).unwrap();
            assert_eq!(
                bucket.downloads().len() - downloads,
                2 - batches_that_arrive,
                "{batches_that_arrive} batch(es) arrived"
            );
            assert_eq!(output_files(&options.output), before);
        }

        // Nor does a bucket that cannot be listed read as an empty one.
        bucket.fail_listings(true);
        let error = run(&options, &|_| {}).unwrap_err();
        assert!(error.starts_with("The packs of bucket memory could not be listed: "), "{error}");
        assert_eq!(output_files(&options.output), before);
    }

    #[test]
    fn a_second_run_reads_no_submission_again_and_one_without_the_archive_reads_nothing() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-again"));
        let options = bucket_run(&bucket, &directory, 2);
        let first = run(&options, &|_| {}).unwrap();
        let before = output_files(&options.output);
        let counts = |meta: &Meta| (meta.submission_count, meta.session_count, meta.export_count, meta.duplicate_sessions_skipped);

        // With the archive: it is listed, and nothing of it is downloaded.
        let downloads = bucket.downloads().len();
        let second = run(&options, &|_| {}).unwrap();
        assert_eq!(bucket.downloads().len() - downloads, 0);
        assert_eq!((counts(&second), output_files(&options.output)), (counts(&first), before.clone()));

        // Without it: the bucket is not asked at all, and may be gone.
        bucket.fail_after(Some(0));
        let offline = Options {
            archive: None,
            ..bucket_run(&bucket, &directory, 2)
        };
        let (third, log) = run_logged(&offline);
        assert_eq!((counts(&third.unwrap()), output_files(&options.output)), (counts(&first), before));
        // It says which archive it replays, and as of when.
        let replayed = log.iter().find(|line| line.contains("to replay")).expect("what it replays");
        assert!(
            replayed.starts_with("3 submission(s) to replay, as bucket memory was listed at 20"),
            "{replayed}"
        );
    }

    #[test]
    fn a_pack_added_to_the_archive_is_the_only_one_read() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-added"));
        let options = bucket_run(&bucket, &directory, 2);
        run(&options, &|_| {}).unwrap();

        // A newer submission that exports a stored session again, and a session of its own.
        let newest = export_string(&[titled_session(100.0, 96659, "Newest Title"), titled_session(300.0, 96662, "Another")]);
        bucket.put("packs/2026/10/05/00-z.pack", pack_of(&[("2026-10/2026-10-05_000000Z_s3.json", newest)]));
        let downloads = bucket.downloads().len();
        run(&options, &|_| {}).unwrap();

        // The new pack's index and its one batch.
        assert_eq!(reads_since(&bucket, downloads), (1, vec!["packs/2026/10/05/00-z.pack".to_owned()]));
        let quests = read(&options.output.join("foreverQuestTraces.lua"));
        // The copy stored before is the older one now.
        assert!(
            quests.contains("Newest Title") && quests.contains("Another") && !quests.contains("New Title"),
            "{quests}"
        );
        assert_eq!(output_files(&options.output), observed_anew(&bucket));
    }

    /// The compactor takes a removed submission out of its pack, under the pack's key.
    #[test]
    fn a_submission_removed_from_the_archive_leaves_the_output_and_nothing_is_read_for_it() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-removed"));
        let options = bucket_run(&bucket, &directory, 2);
        run(&options, &|_| {}).unwrap();

        // The newer pack without its newer submission, which held the newest copy of a session.
        let older_copy = export_string(&[titled_session(100.0, 96659, "Old Title")]);
        bucket.put(NEWER_PACK, pack_of(&[("2026-10/2026-10-02_000000Z_s1.json", older_copy)]));
        let downloads = bucket.downloads().len();
        let meta = run(&options, &|_| {}).unwrap();

        // The index of the pack that was written again, and no submission.
        assert_eq!(reads_since(&bucket, downloads), (0, vec![NEWER_PACK.to_owned()]));
        let quests = read(&options.output.join("foreverQuestTraces.lua"));
        // The copy that was the older one is the session's only one now.
        assert!(
            quests.contains("Old Title") && !quests.contains("New Title") && !quests.contains("Other"),
            "{quests}"
        );
        assert_eq!((meta.submission_count, meta.duplicate_sessions_skipped), (2, 0));
        assert_eq!(output_files(&options.output), observed_anew(&bucket));

        // Nor does a run without the archive replay it: the store still holds what was observed
        // in it, and the listing no longer names it.
        std::fs::remove_dir_all(&options.output).unwrap();
        let offline = Options {
            archive: None,
            ..bucket_run(&bucket, &directory, 2)
        };
        run(&offline, &|_| {}).unwrap();
        assert_eq!(output_files(&options.output), observed_anew(&bucket));
    }

    #[test]
    fn a_submission_that_is_another_one_under_its_name_is_read_again() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-changed"));
        let options = bucket_run(&bucket, &directory, 2);
        run(&options, &|_| {}).unwrap();

        // The newer pack again, its older submission with other content.
        let changed = export_string(&[titled_session(150.0, 96663, "Changed")]);
        let unchanged = export_string(&[titled_session(100.0, 96659, "New Title"), titled_session(200.0, 96660, "Other")]);
        let submissions = [
            ("2026-10/2026-10-02_000000Z_s1.json", changed),
            ("2026-10/2026-10-03_000000Z_s2.json", unchanged),
        ];
        bucket.put(NEWER_PACK, pack_of(&submissions));
        let downloads = bucket.downloads().len();
        run(&options, &|_| {}).unwrap();

        // Its pack's index, and its frame alone: the one beside it is the one that was observed.
        assert_eq!(reads_since(&bucket, downloads), (1, vec![NEWER_PACK.to_owned()]));
        let (_, frame) = bucket.downloads().pop().expect("the frame");
        let pack = bucket.object(NEWER_PACK).unwrap();
        let entries = trace_pack::pack::PackReader::open(&pack).unwrap().entries().to_vec();
        assert_eq!(frame, entries[0].offset..entries[0].offset + entries[0].length);
        assert!(read(&options.output.join("foreverQuestTraces.lua")).contains("Changed"));
        assert_eq!(output_files(&options.output), observed_anew(&bucket));
    }

    #[test]
    fn a_submission_that_could_not_be_read_is_read_again_with_the_archive_and_reported_without_it() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-broken"));
        let broken = "2026-10/2026-10-04_000000Z_broken.json";
        bucket.put(
            "packs/2026/10/04/00-b.pack",
            pack_of(&[(broken, "!QuestieTrace:1!abc$def!End:QuestieTrace:1!".to_owned())]),
        );
        let options = bucket_run(&bucket, &directory, 2);
        let skipped = |meta: Meta| meta.skipped_files.into_iter().map(|file| file.name).collect::<Vec<_>>();
        assert_eq!(skipped(run(&options, &|_| {}).unwrap()), [broken]);

        // It is asked for again, and nothing else: the cause may be gone.
        let downloads = bucket.downloads().len();
        assert_eq!(skipped(run(&options, &|_| {}).unwrap()), [broken]);
        assert_eq!(reads_since(&bucket, downloads), (1, vec![]));

        // Without the archive it is reported as it was.
        let offline = Options {
            archive: None,
            ..bucket_run(&bucket, &directory, 2)
        };
        assert_eq!(skipped(run(&offline, &|_| {}).unwrap()), [broken]);
    }

    /// A pack that was damaged where it is kept, and is whole again, lists the same submissions
    /// with the same fingerprints: only reading them again tells.
    #[test]
    fn a_submission_of_a_pack_that_was_damaged_and_is_whole_again_is_read() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-damaged"));
        let options = bucket_run(&bucket, &directory, 2);
        let whole = bucket.object(NEWER_PACK).unwrap();
        // A byte of its older submission's frame is another one.
        let frame = trace_pack::pack::PackReader::open(&whole).unwrap().entries()[0].clone();
        let mut damaged = whole.clone();
        damaged[(frame.offset + frame.length / 2) as usize] ^= 0xff;
        bucket.put(NEWER_PACK, damaged);
        let skipped = |meta: Meta| meta.skipped_files.into_iter().map(|file| file.name).collect::<Vec<_>>();
        assert_eq!(skipped(run(&options, &|_| {}).unwrap()), [frame.name.as_str()]);

        bucket.put(NEWER_PACK, whole);
        let downloads = bucket.downloads().len();
        assert_eq!(skipped(run(&options, &|_| {}).unwrap()), Vec::<String>::new());
        // Its pack's index, and its frame alone.
        assert_eq!(reads_since(&bucket, downloads), (1, vec![NEWER_PACK.to_owned()]));
        assert_eq!(output_files(&options.output), observed_anew(&bucket));
    }

    /// A file's fingerprint is its size and when it was written, which do not tell whether a
    /// reading of it that failed would fail again.
    #[test]
    fn a_file_that_could_not_be_read_is_read_again_by_the_next_run() {
        let checkout = Checkout::new();
        let (store, output) = (TempDir::new("store"), TempDir::new("output"));
        let options = checkout.run_keeping(&store, &output.0, 2);
        let (misread, other) = ("2026-10/2026-10-02_000000Z_misread.json", "2026-10/2026-10-01_000000Z_other.json");
        checkout
            .submission(misread, &export_string(&[titled_session(100.0, 96659, "Read At Last")]))
            .submission(other, &export_string(&[titled_session(200.0, 96660, "Other")]));
        let (whole, written) = (
            std::fs::read(checkout.path(misread)).unwrap(),
            std::fs::metadata(checkout.path(misread)).unwrap().modified().unwrap(),
        );
        let skipped = |meta: Meta| meta.skipped_files.into_iter().map(|file| file.name).collect::<Vec<_>>();

        // As a reading that fails gives it: nothing of it, in a file of its size and time.
        std::fs::write(checkout.path(misread), vec![b' '; whole.len()]).unwrap();
        set_written(&checkout.path(misread), written);
        assert_eq!(skipped(run(&options, &|_| {}).unwrap()), [misread]);

        // It reads now, and neither its size nor its time say so.
        std::fs::write(checkout.path(misread), &whole).unwrap();
        set_written(&checkout.path(misread), written);
        let (meta, log) = run_logged(&options);
        assert_eq!(skipped(meta.unwrap()), Vec::<String>::new());
        assert!(log.contains(&"1 submission(s) already observed, 1 to observe".to_owned()), "{log:?}");
        assert!(read(&output.0.join("foreverQuestTraces.lua")).contains("Read At Last"));
    }

    #[test]
    fn a_checkout_run_again_observes_only_the_files_that_were_written_since() {
        let checkout = Checkout::new();
        let (store, output) = (TempDir::new("store"), TempDir::new("output"));
        let options = checkout.run_keeping(&store, &output.0, 2);
        let (older, newer) = ("2026-10/2026-10-01_000000Z_s1.json", "2026-10/2026-10-02_000000Z_s2.json");
        checkout
            .submission(older, &export_string(&[titled_session(100.0, 96659, "Title")]))
            .submission(newer, &export_string(&[titled_session(200.0, 96660, "Other")]));
        let observed = || {
            let (meta, log) = run_logged(&options);
            meta.unwrap();
            log.into_iter().find(|line| line.ends_with("to observe")).expect("what the run was to observe")
        };
        assert_eq!(observed(), "0 submission(s) already observed, 2 to observe");
        assert_eq!(observed(), "2 submission(s) already observed, 0 to observe");

        // One of them written again. File times are coarse on some disks: a minute later.
        let written = std::fs::metadata(checkout.path(older)).unwrap().modified().unwrap();
        checkout.submission(older, &export_string(&[titled_session(100.0, 96659, "Title Now")]));
        set_written(&checkout.path(older), written + std::time::Duration::from_secs(60));
        assert_eq!(observed(), "1 submission(s) already observed, 1 to observe");
        let quests = read(&output.0.join("foreverQuestTraces.lua"));
        assert!(quests.contains("Title Now") && quests.contains("Other"), "{quests}");
    }

    /// Eight submissions, each in a pack of its own, so that each is a download of its own.
    #[test]
    fn a_sample_is_observed_alone_and_the_rest_by_the_run_that_asks_for_all() {
        let (bucket, directory) = (Arc::new(MemoryBucket::new()), TempDir::new("bucket-sample"));
        let keys: Vec<String> = (1..=8).map(|day| format!("2026-10/2026-10-{day:02}_000000Z_s{day}.json")).collect();
        for (day, key) in (1..=8).zip(&keys) {
            let export = export_string(&[titled_session(100.0 * f64::from(day), 96660 + i64::from(day), &format!("Title {day}"))]);
            bucket.put(&format!("packs/2026/10/{day:02}/00-p.pack"), pack_of(&[(key, export)]));
        }
        let sampled = keys.iter().filter(|key| in_sample(key, 50.0)).count();
        assert!((1..8).contains(&sampled), "half of them is neither none nor all: {sampled}");
        let all = bucket_run(&bucket, &directory, 2);
        let half = Options {
            sample_percent: Some(50.0),
            ..bucket_run(&bucket, &directory, 2)
        };
        let without_the_archive = |sample_percent| Options {
            archive: None,
            sample_percent,
            ..bucket_run(&bucket, &directory, 2)
        };

        // Only the sample is read.
        let downloads = bucket.downloads().len();
        let meta = run(&half, &|_| {}).unwrap();
        assert_eq!((meta.submission_count, reads_since(&bucket, downloads).0), (sampled, sampled));
        let of_the_sample = output_files(&half.output);

        // Without the archive the same sample replays, and the whole listing does not.
        let error = run(&without_the_archive(None), &|_| {}).unwrap_err();
        assert!(error.contains(&format!("lacks {} of the 8 submission(s) to replay", 8 - sampled)), "{error}");
        run(&without_the_archive(Some(50.0)), &|_| {}).unwrap();
        assert_eq!(output_files(&half.output), of_the_sample);

        // All of it: what the sample left out is read, and nothing else.
        let downloads = bucket.downloads().len();
        let meta = run(&all, &|_| {}).unwrap();
        assert_eq!((meta.submission_count, reads_since(&bucket, downloads)), (8, (8 - sampled, vec![])));
        assert_eq!(output_files(&all.output), observed_anew(&bucket));

        // The sample again, of a store that holds more than it.
        run(&without_the_archive(Some(50.0)), &|_| {}).unwrap();
        assert_eq!(output_files(&half.output), of_the_sample);
    }

    #[test]
    fn a_run_without_the_archive_refuses_a_store_that_lacks_what_it_is_to_replay() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-lacking"));
        let offline = Options {
            archive: None,
            ..bucket_run(&bucket, &directory, 1)
        };
        // Nothing was ever listed.
        let error = run(&offline, &|_| {}).unwrap_err();
        assert!(error.contains("holds no listing of the archive"), "{error}");

        // A run with the archive that stopped after its first batch: two of three submissions.
        bucket.fail_after(Some(downloads_to_list(&bucket) + 1));
        run(&bucket_run(&bucket, &directory, 1), &|_| {}).unwrap_err();
        let error = run(&offline, &|_| {}).unwrap_err();
        assert!(error.contains("lacks 1 of the 3 submission(s) to replay"), "{error}");
        assert!(!directory.0.join("output").exists());
    }

    /// The files of the store of observer `version` in `store`.
    fn store_files(store: &Path, version: &str) -> Vec<PathBuf> {
        let files = std::fs::read_dir(store).unwrap().map(|entry| entry.unwrap().path());
        files.filter(|path| path.file_name().unwrap().to_string_lossy().contains(version)).collect()
    }

    /// Makes the store of observer `version` one that a run last used `days` ago.
    fn last_used(store: &Path, version: &str, days: u64) {
        for file in store_files(store, version) {
            set_written(&file, SystemTime::now() - std::time::Duration::from_secs(days * 86_400));
        }
    }

    #[test]
    fn another_observer_version_observes_everything_again_and_keeps_the_last_ones_store() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-versions"));
        let options = bucket_run(&bucket, &directory, 2);
        let versions = ["00000000000000aa", "00000000000000bb"];
        run_as(&options, versions[0], &|_| {}).unwrap();
        let before = output_files(&options.output);
        // Months on a change to an observer do not cost the store to go back to.
        last_used(&options.store, versions[0], 90);

        let downloads = bucket.downloads().len();
        run_as(&options, versions[1], &|_| {}).unwrap();
        // Both batches again. The packs' indexes are the same for every version.
        assert_eq!(bucket.downloads().len() - downloads, 2);
        assert_eq!(output_files(&options.output), before);

        // Back on the first version, nothing is read: its store was kept.
        let downloads = bucket.downloads().len();
        run_as(&options, versions[0], &|_| {}).unwrap();
        assert_eq!(bucket.downloads().len() - downloads, 0);
    }

    #[test]
    fn a_run_that_wrote_its_output_removes_the_stores_of_no_more_use_and_says_what_it_keeps() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-tidy"));
        let options = bucket_run(&bucket, &directory, 2);
        let versions = ["00000000000000aa", "00000000000000bb", "00000000000000cc"];
        run_as(&options, versions[0], &|_| {}).unwrap();
        run_as(&options, versions[1], &|_| {}).unwrap();
        last_used(&options.store, versions[0], 30);
        last_used(&options.store, versions[1], 20);
        let kept = |version: &str| {
            store_files(&options.store, version)
                .iter()
                .any(|file| file.extension().is_some_and(|ending| ending == "sqlite3"))
        };

        // A run that cannot write its output leaves the store as it was.
        std::fs::write(directory.0.join("a file"), b"in the way").unwrap();
        let nowhere = Options {
            output: directory.0.join("a file/output"),
            ..bucket_run(&bucket, &directory, 2)
        };
        let error = run_as(&nowhere, versions[2], &|_| {}).unwrap_err();
        assert!(error.starts_with("Writing "), "{error}");
        assert!(kept(versions[0]) && kept(versions[1]));
        // That run observed with the third version and used its store: the others are as old
        // as they were.
        last_used(&options.store, versions[0], 30);
        last_used(&options.store, versions[1], 20);

        let log = std::cell::RefCell::new(Vec::new());
        run_as(&options, versions[2], &|line| log.borrow_mut().push(line.to_owned())).unwrap();
        let log = log.into_inner();
        // The one used last before this run stays, the older one goes, and the run says both.
        assert!(!kept(versions[0]) && kept(versions[1]));
        let said = |start: &str, end: &str| log.iter().any(|line| line.starts_with(start) && line.ends_with(end));
        assert!(
            said(
                "Removed observations-",
                "00000000000000aa.sqlite3 from the observation store: no run used it for 14 days"
            ),
            "{log:?}"
        );
        assert!(
            said(
                "The observation store keeps what 1 other observer version(s) observed, ",
                " in the last 14 days"
            ),
            "{log:?}"
        );
    }

    #[test]
    fn workers_stay_a_few_submissions_ahead_of_the_fold_however_large_the_batches() {
        // Batches of one submission, as a checkout or a sparse sample gives: four each.
        assert_eq!(batches_ahead(12, 1000, 1000), 48);
        // 15,869 submissions in 934 batches, 17 to a batch: four submissions each would be less
        // than a batch, and every worker needs one.
        assert_eq!(batches_ahead(28, 934, 15_869), 28);
        // Batches of two: half as many of them.
        assert_eq!(batches_ahead(10, 500, 1000), 20);
        assert_eq!(batches_ahead(2, 0, 0), 2);
    }

    /// A session that targeted npc `npc_id`, called `name`.
    fn npc_session(started_at: f64, npc_id: i64, name: &str) -> Json {
        json!({
            "startedAt": started_at,
            "startedAtPrecise": started_at + 0.5,
            "events": [],
            "functions": {
                "GetLocale": { "player": stream([(0.0, json!("enUS"))]) },
                "UnitGUID": { "target": stream([(3.0, json!(format!("Creature-0-5208-0-7-{npc_id}-000031")))]) },
                "UnitName": { "target": stream([(3.0, json!({ "1": name, "n": 2 }))]) },
            },
        })
    }

    #[test]
    fn leaves_out_a_submission_that_saw_an_npc_only_an_unofficial_server_has_and_names_it() {
        let checkout = Checkout::new();
        checkout
            .submission(
                "2026-10/2026-10-01_000000Z_official.json",
                &export_string(&[npc_session(100.0, 300000, "Official")]),
            )
            .submission(
                "2026-10/2026-10-02_000000Z_private.json",
                &export_string(&[titled_session(200.0, 96659, "Quest"), npc_session(300.0, 900100, "EverDawn")]),
            );
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 2).unwrap();

        assert_eq!((meta.session_count, meta.submission_count), (1, 1));
        assert_eq!(meta.unofficial_files.len(), 1);
        assert_eq!(meta.unofficial_files[0].name, "2026-10/2026-10-02_000000Z_private.json");
        assert_eq!(meta.unofficial_files[0].reasons, ["npc 900100"]);
        let npcs = std::fs::read_to_string(output.0.join("foreverNpcTraces.lua")).unwrap();
        assert!(npcs.contains("[300000] = {") && !npcs.contains("900100"), "{npcs}");
    }

    #[test]
    fn folds_a_session_exported_twice_in_one_submission_once() {
        let checkout = Checkout::new();
        checkout.submission(
            "2026-10/2026-10-01_000000Z_twice.json",
            &export_string(&[npc_session(100.0, 300000, "Official"), npc_session(100.0, 300000, "Official")]),
        );
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 1).unwrap();

        assert_eq!((meta.session_count, meta.submission_count, meta.duplicate_sessions_skipped), (1, 1, 1));
    }

    #[test]
    fn leaves_out_a_submission_that_met_an_unofficial_npc_only_in_a_later_export_of_a_session() {
        let checkout = Checkout::new();
        checkout
            .submission(
                "2026-10/2026-10-01_000000Z_official.json",
                &export_string(&[npc_session(50.0, 300000, "Official")]),
            )
            .submission(
                "2026-10/2026-10-02_000000Z_late.json",
                &export_string(&[npc_session(100.0, 300000, "Official"), npc_session(100.0, 900100, "EverDawn")]),
            );
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 2).unwrap();

        assert_eq!((meta.session_count, meta.submission_count), (1, 1));
        assert_eq!(meta.unofficial_files[0].reasons, ["npc 900100"]);
    }

    #[test]
    fn leaves_out_the_copy_of_a_session_of_an_unofficial_submission_in_another_submission() {
        let checkout = Checkout::new();
        // The same session, exported twice: the newer export has met the unofficial npc, the older one not yet.
        checkout
            .submission(
                "2026-10/2026-10-01_000000Z_early.json",
                &export_string(&[npc_session(100.0, 300000, "Official")]),
            )
            .submission(
                "2026-10/2026-10-02_000000Z_late.json",
                &export_string(&[npc_session(100.0, 900100, "EverDawn")]),
            );
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 2).unwrap();

        assert_eq!((meta.session_count, meta.submission_count), (0, 1));
        assert_eq!(meta.unofficial_files.len(), 1);
    }

    #[test]
    fn leaves_out_every_submission_of_a_blocked_contributor_even_when_it_saw_nothing_unofficial() {
        use crate::merge::blocked_contributors::BLOCKED_CONTRIBUTORS;
        let checkout = Checkout::new();
        let from = |contributor: &str, key: &str, title: &str| {
            let export_string = export_string(&[titled_session(100.0, 96659, title)]);
            checkout.write(key, json!({ "id": key, "contributor_id": contributor, "export_string": export_string }));
        };
        from("0123456789abcdef0123456789abcdef", "2026-10/2026-10-01_000000Z_other.json", "Other");
        from(BLOCKED_CONTRIBUTORS[0], "2026-10/2026-10-02_000000Z_blocked.json", "Blocked");
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 2).unwrap();

        assert_eq!(meta.submission_count, 1);
        assert_eq!(meta.unofficial_files.len(), 1);
        assert_eq!(meta.unofficial_files[0].name, "2026-10/2026-10-02_000000Z_blocked.json");
        assert_eq!(meta.unofficial_files[0].contributor.as_deref(), Some(BLOCKED_CONTRIBUTORS[0]));
        assert_eq!(meta.unofficial_files[0].reasons, ["blocked contributor"]);
    }

    #[test]
    fn folds_the_newest_copy_of_each_session_and_counts_what_it_read() {
        let checkout = Checkout::new();
        let broken = "!QuestieTrace:1!abc$def!End:QuestieTrace:1!";
        let old = export_string(&[titled_session(100.0, 96659, "Old Title")]);
        let new = export_string(&[titled_session(100.0, 96659, "New Title")]);
        checkout
            .submission("2026-09/2026-09-01_000000Z_old.json", &old)
            // The newest submission holds the session twice: two exports.
            .submission("2026-10/2026-10-01_000000Z_new.json", &format!("{new}\n{new}"))
            .submission("2026-10/2026-10-02_000000Z_broken.json", broken)
            .submission(
                "2026-10/2026-10-03_000000Z_partial.json",
                &format!("{}{}", &old[..40], export_string(&[titled_session(200.0, 96660, "Other")])),
            );
        let output = TempDir::new("output");

        let meta = checkout.run(&output.0, 2).unwrap();

        assert_eq!((meta.session_count, meta.submission_count, meta.export_count), (2, 3, 4));
        // Of three copies of the session one is used: both of the newest submission's count.
        assert_eq!(meta.duplicate_sessions_skipped, 2);
        assert_eq!(meta.skipped_files.len(), 1);
        assert_eq!(meta.skipped_files[0].name, "2026-10/2026-10-02_000000Z_broken.json");
        assert_eq!(
            meta.skipped_files[0].error,
            "export 1: payload is not valid print-encoded data (character \"$\")"
        );
        assert_eq!(meta.partial_files.len(), 1);
        assert_eq!(meta.partial_files[0].dropped_exports, ["export 1 has no matching end marker"]);

        let quests = read(&output.0.join("foreverQuestTraces.lua"));
        // Session 100 was folded from the newest submission only.
        assert!(
            quests.contains("        [96659] = {\n            [questKeys.name] = \"New Title\","),
            "{quests}"
        );
        assert!(!quests.contains("Old Title"));
        assert!(quests.contains("        [96660] = {\n            [questKeys.name] = \"Other\","));
        assert!(quests.contains("-- Source trace files: 3\n-- Sessions aggregated: 2"));
        let mut on_disk = serde_json::to_string_pretty(&meta).unwrap();
        on_disk.truncate(on_disk.trim_end().len());
        assert_eq!(read(&output.0.join("meta.json")), on_disk);
        // The TS tool's key and place: no items were looted, so none miss a CSV name.
        assert!(
            on_disk.contains("\"duplicateSessionsSkipped\": 2,\n  \"itemsMissingFromCsv\": [],\n  \"generatedAt\""),
            "{on_disk}"
        );
    }

    /// A session of a level 10 Undead Paladin that saw quest 96659.
    fn undead_paladin_session(started_at: f64) -> Json {
        let player = |value: Json| json!({ "player": stream([(0.0, value)]) });
        json!({
            "startedAt": started_at,
            "startedAtPrecise": started_at + 0.5,
            "events": [],
            "functions": {
                "UnitRace": player(json!({ "n": 3, "1": "Undead", "2": "Scourge", "3": 5 })),
                "UnitClass": player(json!({ "n": 3, "1": "Paladin", "2": "PALADIN", "3": 2 })),
                "UnitLevel": player(json!(10)),
                "GetQuestID": stream([(3.0, json!(96659))]),
            },
        })
    }

    #[test]
    fn gives_the_sessions_of_a_submission_its_contributor() {
        // Characters and objective progress count once per contributor.
        let contributor_of = |submission: Json| {
            let checkout = Checkout::new();
            let key = "2026-10/2026-10-01_000000Z_s0.json";
            checkout.write(key, submission);
            let file = StoredSubmission::file(key.to_owned(), checkout.dir.0.join("submissions").join(key));
            let mut inflater = Inflater::new();
            let submission = file.read(&mut inflater);
            let observed = observe_submission(submission, &mut inflater, &mut Arena::new());
            observed
                .sessions
                .into_iter()
                .map(|session| session.staged.expect("a Forever session").contributor_id)
                .collect::<Vec<_>>()
        };
        let export = export_string(&[undead_paladin_session(100.0), undead_paladin_session(200.0)]);
        let named = json!({ "id": "s0", "contributor_id": "c0ffee", "export_string": export });
        assert_eq!(contributor_of(named), [Some("c0ffee".to_owned()), Some("c0ffee".to_owned())]);
        // An empty contributor id names none, as in the TS reader.
        let anonymous = json!({ "id": "s0", "contributor_id": "", "export_string": export });
        assert_eq!(contributor_of(anonymous), [None, None]);
    }

    #[test]
    fn the_output_does_not_depend_on_the_number_of_threads() {
        let checkout = Checkout::new();
        // Many submissions, each with a copy of a shared session, so copies race between workers.
        for i in 0..60 {
            let sessions = [
                titled_session(1000.0, 96659, &format!("Shared {i}")),
                titled_session(i as f64, 97000 + i, &format!("Own {i}")),
            ];
            checkout.submission(&format!("2026-10/2026-10-01_{i:06}Z_s.json"), &export_string(&sessions));
        }
        let (one, many) = (TempDir::new("one"), TempDir::new("many"));
        let meta_one = checkout.run(&one.0, 1).unwrap();
        let meta_many = checkout.run(&many.0, 8).unwrap();
        assert_eq!((meta_one.session_count, meta_one.duplicate_sessions_skipped), (61, 59));
        assert_eq!((meta_many.session_count, meta_many.duplicate_sessions_skipped), (61, 59));
        let without_time = |text: String| text.lines().filter(|l| !l.starts_with("-- Generated at: ")).collect::<Vec<_>>().join("\n");
        let quests_one = without_time(read(&one.0.join("foreverQuestTraces.lua")));
        assert_eq!(quests_one, without_time(read(&many.0.join("foreverQuestTraces.lua"))));
        // The newest submission's copy of the shared session names its quest; every other copy is skipped.
        assert!(
            quests_one.contains("[96659] = {\n            [questKeys.name] = \"Shared 59\","),
            "{quests_one}"
        );
        assert!(quests_one.contains("[97000] = {\n            [questKeys.name] = \"Own 0\","));
    }

    #[test]
    fn writes_lookups_and_names_for_classic_ids_too() {
        let checkout = Checkout::new();
        // Quest names reach the corrections from enUS sessions, and the lookups from the others.
        let sessions = [
            localized_session(1.0, "deDE", 25, "Klassisch"),
            localized_session(2.0, "deDE", 96659, "Neu"),
            titled_session(3.0, 25, "Classic"),
            titled_session(4.0, 96659, "New"),
        ];
        checkout.submission("2026-10/2026-10-01_000000Z_a.json", &export_string(&sessions));
        let output = TempDir::new("output");

        checkout.run(&output.0, 2).unwrap();

        let lookup = read(&output.0.join("lookupQuests/deDE.lua"));
        assert!(lookup.contains("[25] = {\"Klassisch\", nil},"), "{lookup}");
        assert!(lookup.contains("[96659] = {\"Neu\", nil},"), "{lookup}");
        let quests = read(&output.0.join("foreverQuestTraces.lua"));
        assert!(quests.contains("[96659] = {\n            [questKeys.name] = \"New\","), "{quests}");
        assert!(quests.contains("[25] = {\n            [questKeys.name] = \"Classic\","), "{quests}");
    }

    #[test]
    fn keeps_what_it_observed_of_an_ignored_quest_in_the_store_but_exports_nothing_of_it() {
        use crate::merge::ignored::IGNORED_QUEST_IDS;
        let ignored = IGNORED_QUEST_IDS[0];
        let key = "2026-10/2026-10-01_000000Z_a.json";
        let checkout = Checkout::new();
        let sessions = [
            localized_session(1.0, "deDE", ignored, "Ignoriert"),
            localized_session(2.0, "deDE", 96659, "Neu"),
            titled_session(3.0, ignored, "Ignored"),
            titled_session(4.0, 96659, "New"),
        ];
        checkout.submission(key, &export_string(&sessions));
        let (store, output) = (TempDir::new("store"), TempDir::new("output"));

        run(&checkout.run_keeping(&store, &output.0, 1), &|_| {}).unwrap();

        for (file, text) in output_files(&output.0) {
            if file != "meta.json" {
                assert!(!text.contains(&format!("[{ignored}]")), "{file} names the quest: {text}");
            }
        }
        assert!(read(&output.0.join("foreverQuestTraces.lua")).contains("[96659]"));
        let file = std::fs::read_dir(&store.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "sqlite3"))
            .expect("the store file");
        let observed = crate::store::Reader::open(&file).unwrap().get(key).unwrap().expect("the submission's entry");
        let names: Vec<i64> = observed
            .sessions
            .iter()
            .filter_map(|session| session.staged.as_ref())
            .flat_map(|staged| staged.quest_name.groups.iter().map(|group| group.entity_id))
            .collect();
        assert!(names.contains(&ignored), "{names:?}");
    }

    #[test]
    fn a_run_removes_its_spill_directory_whether_it_succeeds_or_not() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000100Z_a.json", &export_string(&[titled_session(100.0, 96659, "A Title")]));
        let output = TempDir::new("output");
        checkout.run(&output.0, 2).unwrap();
        assert!(!checkout.dir.0.join("spill").exists(), "removed after a run that wrote its output");

        checkout.submission("2026-10/2026-10-01_000000Z_broken.json", "!QuestieTrace:1!abc$def!End:QuestieTrace:1!");
        std::fs::remove_file(checkout.dir.0.join("submissions/2026-10/2026-10-01_000100Z_a.json")).unwrap();
        checkout.run(&output.0, 2).unwrap_err();
        assert!(!checkout.dir.0.join("spill").exists(), "removed after a run that failed");
    }

    #[test]
    fn a_spill_directory_that_holds_anything_is_refused_and_left_as_it_is() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000100Z_a.json", &export_string(&[titled_session(100.0, 96659, "A Title")]));
        let kept = checkout.dir.0.join("spill/someone's.txt");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "not the extractor's").unwrap();
        let output = TempDir::new("output");

        let error = checkout.run(&output.0, 2).unwrap_err();

        assert!(error.contains("not the extractor's") && error.contains("--spill-dir"), "{error}");
        assert_eq!(read(&kept), "not the extractor's");
        assert!(!output.0.join("meta.json").exists(), "no output from a refused run");
    }

    #[test]
    fn a_spill_directory_a_stopped_run_left_is_cleared_and_used() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000100Z_a.json", &export_string(&[titled_session(100.0, 96659, "A Title")]));
        let spill = checkout.dir.0.join("spill");
        std::fs::create_dir_all(spill.join("npcSpawns.segments")).unwrap();
        std::fs::write(spill.join(SPILL_MARKER), "").unwrap();
        std::fs::write(spill.join("npcSpawns.bin"), "half a log").unwrap();
        let output = TempDir::new("output");

        checkout.run(&output.0, 2).unwrap();

        assert!(output.0.join("meta.json").exists());
        assert_eq!(std::fs::read_dir(&spill).unwrap().count(), 0, "emptied, and kept: the run did not make it");
    }

    #[test]
    fn a_run_that_loads_no_submission_keeps_the_previous_output() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000000Z_broken.json", "!QuestieTrace:1!abc$def!End:QuestieTrace:1!");
        let output = TempDir::new("output");
        std::fs::write(output.0.join("meta.json"), "previous").unwrap();
        std::fs::create_dir_all(output.0.join("lookupItems")).unwrap();
        std::fs::write(output.0.join("lookupItems/deDE.lua"), "previous").unwrap();

        let error = checkout.run(&output.0, 2).unwrap_err();

        assert_eq!(error, "No submission could be loaded; keeping the previous output");
        assert_eq!(read(&output.0.join("meta.json")), "previous");
        assert_eq!(read(&output.0.join("lookupItems/deDE.lua")), "previous");
    }

    #[test]
    fn replaces_the_lookup_directories_and_leaves_no_staging_behind() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000000Z_a.json", &export_string(&[titled_session(1.0, 96659, "Title")]));
        let output = TempDir::new("output");
        std::fs::create_dir_all(output.0.join("lookupItems")).unwrap();
        std::fs::write(output.0.join("lookupItems/frFR.lua"), "a locale the new run has no data for").unwrap();

        checkout.run(&output.0, 2).unwrap();

        assert!(!output.0.join("lookupItems/frFR.lua").exists());
        assert!(output.0.join("lookupItems").is_dir());
        assert!(!output.0.join(".lookups-staging").exists());
        assert!(output.0.join("meta.json").exists());
    }

    /// Every value of the column `name` of a Parquet file, as text; null as "null".
    fn parquet_column(path: &Path, name: &str) -> Vec<String> {
        use arrow_array::cast::AsArray;
        use arrow_array::types::{Float64Type, Int32Type, Int64Type};
        use arrow_array::Array;
        use arrow_schema::DataType;
        let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let reader = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(file)
            .unwrap()
            .build()
            .unwrap();
        let mut values = Vec::new();
        for batch in reader {
            let batch = batch.unwrap();
            let column = batch.column_by_name(name).unwrap_or_else(|| panic!("no column {name}"));
            for row in 0..column.len() {
                values.push(if column.is_null(row) {
                    "null".to_owned()
                } else {
                    match column.data_type() {
                        DataType::Utf8 => column.as_string::<i32>().value(row).to_owned(),
                        DataType::Int32 => column.as_primitive::<Int32Type>().value(row).to_string(),
                        DataType::Int64 => column.as_primitive::<Int64Type>().value(row).to_string(),
                        DataType::Float64 => column.as_primitive::<Float64Type>().value(row).to_string(),
                        DataType::Boolean => column.as_boolean().value(row).to_string(),
                        other => panic!("column {name} is {other}"),
                    }
                });
            }
        }
        values
    }

    /// The rows of a Parquet file, each its `columns` joined by "|".
    fn parquet_rows(path: &Path, columns: &[&str]) -> Vec<String> {
        let columns: Vec<Vec<String>> = columns.iter().map(|name| parquet_column(path, name)).collect();
        (0..columns[0].len())
            .map(|row| columns.iter().map(|column| column[row].as_str()).collect::<Vec<_>>().join("|"))
            .collect()
    }

    #[test]
    fn should_write_every_replayed_session_and_what_was_observed_in_it_as_parquet() {
        let checkout = Checkout::new();
        let (old, new) = ("2026-09/2026-09-01_000000Z_old.json", "2026-10/2026-10-01_000000Z_new.json");
        checkout
            .submission(old, &export_string(&[titled_session(100.0, 96659, "Old Title")]))
            .submission(
                new,
                &export_string(&[titled_session(100.0, 96659, "New Title"), localized_session(300.0, "deDE", 96661, "Der Titel")]),
            );
        let (output, parquet) = (TempDir::new("output"), TempDir::new("parquet"));
        let store = TempDir::new("store");
        let options = Options {
            parquet: Some(parquet.0.clone()),
            ..checkout.run_keeping(&store, &output.0, 2)
        };

        run(&options, &|_| {}).unwrap();

        let sessions = parquet_rows(
            &generated(&parquet.0, "sessions-"),
            &[
                "submission",
                "rank",
                "idx",
                "session_key",
                "status",
                "interface_version",
                "build",
                "client_locale",
                "observed",
            ],
        );
        assert_eq!(
            sessions,
            [
                format!("{new}|0|0|100:100.5|used|null|null|enUS|true"),
                format!("{new}|0|1|300:300.5|used|null|null|deDE|true"),
                format!("{old}|1|0|100:100.5|duplicate|null|null|enUS|true"),
            ]
        );
        let observations = parquet_rows(
            &generated(&parquet.0, "observations-"),
            &["submission", "idx", "kind", "field", "entity", "locale", "value", "count"],
        );
        assert!(
            observations.contains(&format!("{new}|0|scalar|quest_name|96659|null|\"New Title\"|1")),
            "{observations:#?}"
        );
        assert!(
            observations.contains(&format!("{new}|1|lookup|quest_name|96661|deDE|\"Der Titel\"|1")),
            "{observations:#?}"
        );
        // The copy that was not used is there too, for the views to leave out.
        assert!(
            observations.contains(&format!("{old}|0|scalar|quest_name|96659|null|\"Old Title\"|1")),
            "{observations:#?}"
        );
        assert!(read(&parquet.0.join("views.sql")).contains("CREATE OR REPLACE VIEW observations"));
        assert!(!parquet.0.join(".parquet-staging").exists());
    }

    #[test]
    fn should_write_no_parquet_unless_asked() {
        let checkout = Checkout::new();
        checkout.submission("2026-10/2026-10-01_000000Z_a.json", &export_string(&[titled_session(1.0, 96659, "Title")]));
        let output = TempDir::new("output");

        checkout.run(&output.0, 2).unwrap();

        for name in ["views.sql", ".parquet-staging"] {
            assert!(!output.0.join(name).exists(), "{name}");
        }
        assert!(std::fs::read_dir(&output.0)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".parquet")));
    }

    fn generated(dir: &Path, prefix: &str) -> PathBuf {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    #[test]
    fn should_refuse_a_parquet_directory_inside_the_spill_directory() {
        let dir = TempDir::new("spill");
        assert!(refuse_parquet_inside_spill(&dir.0.join("out"), &dir.0).is_err());
        assert!(refuse_parquet_inside_spill(&dir.0, &dir.0).is_err());
        assert!(refuse_parquet_inside_spill(&dir.0.join("other"), &dir.0.join("spill")).is_ok());
    }
}
