//! A full extraction run over an archive: a trace-data checkout, a directory of packs, or the
//! packs of the archive bucket. Ports the parts of `extract-corrections.ts` that remain without
//! the incremental store.
//!
//! Submissions are read newest first, a batch at a time (neighbouring frames of a pack in one
//! read), decoded and observed on worker threads, and folded in order on this thread, so of each
//! session only the first copy met (the newest, so the most complete) is used. Exports are
//! cumulative: one session shows up in many submissions. Nothing read from a bucket is written to
//! disk: a worker downloads its batch, observes it and lets it go.

use crate::accumulator::Accumulator;
use crate::finalize::{finalize, Bundle, ItemMissingFromCsv};
use crate::lua::iso_timestamp;
use crate::observe::{observe_session, StagedSession};
use crate::pipeline::process_in_order;
use serde::Serialize;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};
use trace_data::source::in_sample;
use trace_data::submission::Submission;
use trace_data::{Arena, Inflater, SessionKey};
use trace_pack::source::{self, Archive, StoredSubmission};

pub struct Options {
    /// Where the submissions are read from.
    pub archive: Archive,
    pub output: PathBuf,
    /// Only this percentage of submissions, the same ones every run.
    pub sample_percent: Option<f64>,
    /// Worker threads decoding and observing submissions.
    pub threads: usize,
    /// Log approximately how much memory the fold holds per field.
    pub stats: bool,
    /// Where the fold's observations are written while the run lasts: a directory that does not
    /// exist or is empty, removed when the run ends.
    pub spill_dir: PathBuf,
    /// Bytes of a field's observations merged at a time ([`crate::spilled::SEGMENT_BYTES`]).
    pub segment_bytes: u64,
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
    /// Session copies skipped because a newer copy was already folded in.
    pub duplicate_sessions_skipped: usize,
    /// Exported items and the locales whose ItemSparse CSV (merge/resources) has no name for them:
    /// the CSVs may need an update. Ascending.
    pub items_missing_from_csv: Vec<ItemMissingFromCsv>,
    pub generated_at: String,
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

/// One submission after observing, before folding.
struct ObservedSubmission {
    key: String,
    export_count: usize,
    dropped_exports: Vec<String>,
    error: Option<String>,
    sessions: Vec<ObservedSession>,
}

struct ObservedSession {
    key: Option<SessionKey>,
    /// A copy of a session already used: not observed.
    duplicate: bool,
    /// None for sessions that are not observed (not Forever) or duplicates.
    staged: Option<StagedSession>,
}

/// Why a batch of submissions could not be observed. Either ends the run.
enum BatchFailure {
    /// The batch could not be downloaded, with the reason.
    Download(String),
    /// Observing the submission with this key panicked.
    Observing(String),
}

/// Reads a batch of the listing and observes each of its submissions, in order.
fn observe_batch(
    batch: &[StoredSubmission],
    inflater: &mut Inflater,
    arena: &mut Arena,
    used: &RwLock<HashSet<SessionKey>>,
) -> Result<Vec<ObservedSubmission>, BatchFailure> {
    let fetched = source::fetch(batch).map_err(|error| BatchFailure::Download(error.to_string()))?;
    let mut observed = Vec::with_capacity(batch.len());
    for (index, file) in batch.iter().enumerate() {
        // Caught here to name the submission: the batch holds many. The run ends either way.
        let submission = catch_unwind(AssertUnwindSafe(|| {
            observe_submission(&file.key, fetched.submission(index, inflater), inflater, arena, used)
        }));
        observed.push(submission.map_err(|_| BatchFailure::Observing(file.key.clone()))?);
    }
    Ok(observed)
}

/// Decodes and observes one submission, read from the file `key` names. Sessions in `used` were
/// folded from newer submissions: their copies here are duplicates and not observed.
fn observe_submission(key: &str, submission: Submission, inflater: &mut Inflater, arena: &mut Arena, used: &RwLock<HashSet<SessionKey>>) -> ObservedSubmission {
    // A character is counted once per contributor (see observers/quest/characters.rs).
    let contributor_id = (!submission.contributor_id.is_empty()).then(|| submission.contributor_id.clone());
    let decoded = submission.decode(arena);
    // Only the first copy of a session in a submission is used.
    let mut seen = HashSet::new();
    let mut sessions = Vec::new();
    for trace in &decoded.traces {
        for session in trace.sessions() {
            let key = session.key();
            let duplicate = key.is_some_and(|k| !seen.insert(k) || used.read().expect("no thread panics holding the lock").contains(&k));
            let staged = if duplicate {
                None
            } else {
                observe_session(&session).map(|staged| StagedSession {
                    contributor_id: contributor_id.clone(),
                    ..staged
                })
            };
            sessions.push(ObservedSession { key, duplicate, staged });
        }
    }
    let observed = ObservedSubmission {
        key: key.to_owned(),
        export_count: decoded.traces.len(),
        dropped_exports: decoded.dropped_exports,
        error: decoded.error,
        sessions,
    };
    // The next submission inflates into this one's buffers and decodes into this arena.
    submission.recycle(inflater);
    arena.reset();
    if arena.allocated_bytes() > ARENA_KEPT_BYTES {
        *arena = Arena::new();
    }
    observed
}

/// The most arena memory a worker keeps between submissions. A reset arena keeps its largest
/// block, which only grows, so without a cap every worker would hold on to the largest
/// submission it ever decoded (5% sample: +2 GB). Per submission the arena takes a median
/// 10 MB, p90 37 MB; caps of 0, 16, 32 and 64 MB ran equally fast, 16 MB used the least memory.
const ARENA_KEPT_BYTES: usize = 16 << 20;

/// What the fold tallies besides the accumulator.
#[derive(Default)]
struct Tally {
    submission_count: usize,
    export_count: usize,
    skipped_files: Vec<SkippedFile>,
    partial_files: Vec<PartialFile>,
    duplicates: usize,
}

fn fold(submission: ObservedSubmission, acc: &mut Accumulator, tally: &mut Tally, used: &RwLock<HashSet<SessionKey>>) -> spill::Result<()> {
    if let Some(error) = submission.error {
        tally.skipped_files.push(SkippedFile { name: submission.key, error });
        return Ok(());
    }
    tally.submission_count += 1;
    tally.export_count += submission.export_count;
    if !submission.dropped_exports.is_empty() {
        tally.partial_files.push(PartialFile {
            name: submission.key,
            dropped_exports: submission.dropped_exports,
        });
    }
    for session in submission.sessions {
        // A copy marked while observing, or one whose key a submission folded meanwhile used:
        // the observing thread could not know yet.
        if session.duplicate
            || session
                .key
                .is_some_and(|key| !used.write().expect("no thread panics holding the lock").insert(key))
        {
            tally.duplicates += 1;
            continue;
        }
        if let Some(staged) = session.staged {
            acc.add(staged)?;
        }
    }
    Ok(())
}

/// Submissions each worker may observe past the fold: enough that a large submission rarely
/// holds the others up, few enough that observed results do not pile up.
const AHEAD_PER_THREAD: usize = 4;

/// How many batches the workers together may be past the fold: [`AHEAD_PER_THREAD`] submissions
/// each, in batches of the listing's mean size, and no less than a batch for each worker.
fn batches_ahead(threads: usize, batches: usize, submissions: usize) -> usize {
    (threads * AHEAD_PER_THREAD * batches).div_ceil(submissions.max(1)).max(threads)
}
const PROGRESS_EVERY: usize = 2000;

/// Runs the extraction and writes every output file; meta.json last, as the mark of a complete run.
pub fn run(options: &Options, log: &dyn Fn(&str)) -> Result<Meta, String> {
    let mut files = options.archive.list().map_err(|e| match &options.archive {
        Archive::Directory(directory) => format!("{} has no readable submissions directory: {e}", directory.display()),
        Archive::Bucket(_) => format!("The packs of {} could not be listed: {e}", options.archive),
    })?;
    if let Some(percent) = options.sample_percent {
        files.retain(|file| in_sample(&file.key, percent));
    }
    if files.is_empty() {
        return Err("The source lists no submissions; keeping the previous output".into());
    }
    log(&format!("{} submission(s) to read", files.len()));

    let spill = SpillDir::create(&options.spill_dir)?;
    let written = extract(options, &files, &spill.path, log).and_then(|(bundle, meta)| {
        write_outputs(&options.output, &bundle, &meta).map_err(|e| format!("Writing {} failed: {e}", options.output.display()))?;
        Ok(meta)
    });
    // What the run wrote is complete either way; the spill directory only held its observations.
    if let Err(error) = spill.remove() {
        log(&format!("WARNING: {error}. Remove it before the next run."));
    }
    written
}

/// Observes every submission and folds it, then merges and renders the output. The fold's
/// observations go to logs in `spill_dir`.
fn extract(options: &Options, files: &[StoredSubmission], spill_dir: &Path, log: &dyn Fn(&str)) -> Result<(Bundle, Meta), String> {
    let spill_failed = |error: spill::Error| format!("The observations in {} could not be written or read back: {error:#}", spill_dir.display());
    let mut acc = Accumulator::create(spill_dir, options.segment_bytes).map_err(spill_failed)?;
    let mut tally = Tally::default();
    let used = RwLock::new(HashSet::new());
    let started = std::time::Instant::now();
    let mut folding = std::time::Duration::ZERO;
    let mut fold_error = None;
    let mut batch_failure = None;
    let mut done = 0;
    let threads = options.threads.max(1);
    let batches = source::batches(files);
    let observed = process_in_order(
        &batches,
        threads,
        batches_ahead(threads, batches.len(), files.len()),
        || (Inflater::new(), Arena::new()),
        |(inflater, arena), batch| observe_batch(&files[batch.clone()], inflater, arena, &used),
        |_, observed| {
            let observed = match observed {
                Ok(observed) => observed,
                Err(failure) => {
                    batch_failure = Some(failure);
                    return ControlFlow::Break(());
                }
            };
            let fold_started = std::time::Instant::now();
            let before = done;
            done += observed.len();
            let folded = observed.into_iter().try_for_each(|submission| fold(submission, &mut acc, &mut tally, &used));
            folding += fold_started.elapsed();
            if done / PROGRESS_EVERY > before / PROGRESS_EVERY || done == files.len() {
                log(&format!("[{done}/{}] submissions observed", files.len()));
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
    // An observer error aborts the run, keeping the previous output (as the TS tool does).
    let failed_observing = |key: &str| format!("Observing {key} failed (see the panic above); keeping the previous output");
    match (observed, batch_failure) {
        (_, Some(BatchFailure::Observing(key))) => return Err(failed_observing(&key)),
        // What the batch holds would be missing from an output that looks complete.
        (_, Some(BatchFailure::Download(error))) => return Err(format!("Reading {} failed: {error}; keeping the previous output", options.archive)),
        // A panic outside any one submission, in a batch that starts at this one.
        (Err(index), None) => return Err(failed_observing(&files[batches[index].start].key)),
        (Ok(()), None) => {}
    }
    if let Some(error) = fold_error {
        return Err(spill_failed(error));
    }
    log(&format!("Folding took {:.1}s of that", folding.as_secs_f64()));
    log(&format!("Observed and folded in {:.1}s", started.elapsed().as_secs_f64()));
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
    let finalize_started = std::time::Instant::now();
    let session_count = acc.session_count();
    let bundle = finalize(acc, tally.submission_count, &generated_at).map_err(spill_failed)?;
    log(&format!("Finalized in {:.1}s", finalize_started.elapsed().as_secs_f64()));
    let meta = Meta {
        session_count,
        submission_count: tally.submission_count,
        export_count: tally.export_count,
        skipped_files: tally.skipped_files,
        partial_files: tally.partial_files,
        duplicate_sessions_skipped: tally.duplicates,
        items_missing_from_csv: bundle.items_missing_from_csv.clone(),
        generated_at,
    };
    Ok((bundle, meta))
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

        fn run(&self, output: &Path, threads: usize) -> Result<Meta, String> {
            let options = Options {
                archive: Archive::Directory(self.dir.0.clone()),
                output: output.to_owned(),
                sample_percent: None,
                threads,
                stats: false,
                spill_dir: self.dir.0.join("spill"),
                segment_bytes: crate::spilled::SEGMENT_BYTES,
            };
            run(&options, &|_| {})
        }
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
            archive,
            output: output.0.clone(),
            sample_percent: None,
            threads: 2,
            stats: false,
            spill_dir: packed.0.join("spill"),
            segment_bytes: crate::spilled::SEGMENT_BYTES,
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
        let (expected, written) = (output_files(&from_checkout.0), output_files(&from_packs.0));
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
        assert_eq!(output_files(&from_bucket.0), expected);
    }

    /// Two packs in a bucket. The older holds one submission. The newer holds two, and its newer
    /// one exports the session of its older one again, under another title.
    fn bucket_of_two_packs() -> Arc<MemoryBucket> {
        let packs = [
            (
                "packs/2026/10/01/00-x.pack",
                vec![("2026-10/2026-10-01_000000Z_s0.json", vec![titled_session(50.0, 96661, "Oldest")])],
            ),
            (
                "packs/2026/10/03/00-y.pack",
                vec![
                    ("2026-10/2026-10-02_000000Z_s1.json", vec![titled_session(100.0, 96659, "Old Title")]),
                    (
                        "2026-10/2026-10-03_000000Z_s2.json",
                        vec![titled_session(100.0, 96659, "New Title"), titled_session(200.0, 96660, "Other")],
                    ),
                ],
            ),
        ];
        let (mut scratch, options) = (Scratch::new(), PackOptions::default());
        let bucket = Arc::new(MemoryBucket::new());
        for (pack, submissions) in packs {
            let mut writer = PackWriter::new();
            for (key, sessions) in submissions {
                let file = json!({ "id": key, "export_string": export_string(&sessions) }).to_string();
                writer.add(build_frame(key, file.as_bytes(), &options, &mut scratch).unwrap());
            }
            bucket.put(pack, writer.finish(options.level).unwrap());
        }
        bucket
    }

    fn bucket_run(bucket: &Arc<MemoryBucket>, directory: &TempDir, threads: usize) -> Options {
        Options {
            archive: Archive::Bucket(bucket.clone()),
            output: directory.0.join("output"),
            sample_percent: None,
            threads,
            stats: false,
            spill_dir: directory.0.join("spill"),
            segment_bytes: crate::spilled::SEGMENT_BYTES,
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

    #[test]
    fn a_download_that_fails_ends_the_run_and_keeps_the_previous_output() {
        let (bucket, directory) = (bucket_of_two_packs(), TempDir::new("bucket-run"));
        // One thread: the batches are read one after the other.
        let options = bucket_run(&bucket, &directory, 1);
        run(&options, &|_| {}).unwrap();
        let before = output_files(&options.output);
        let downloads_before = bucket.downloads().len();
        source::list_remote(bucket.clone()).unwrap();
        let for_the_listing = bucket.downloads().len() - downloads_before;

        // The listing answers, and then no batch, or only the first: its submissions are
        // folded by the time the second fails.
        for batches_that_arrive in [0, 1] {
            bucket.fail_after(Some(for_the_listing + batches_that_arrive));
            let error = run(&options, &|_| {}).unwrap_err();
            assert!(
                error.starts_with("Reading bucket memory failed: ") && error.ends_with("keeping the previous output"),
                "{error}"
            );
            assert_eq!(output_files(&options.output), before, "{batches_that_arrive} batch(es) arrived");
        }

        // Nor does a bucket that cannot be listed read as an empty one.
        bucket.fail_after(Some(0));
        let error = run(&options, &|_| {}).unwrap_err();
        assert!(error.starts_with("The packs of bucket memory could not be listed: "), "{error}");
        assert_eq!(output_files(&options.output), before);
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
            let observed = observe_submission(key, submission, &mut inflater, &mut Arena::new(), &RwLock::new(HashSet::new()));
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
    fn writes_lookups_for_classic_ids_too_but_corrections_only_for_new_ones() {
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
        assert!(!quests.contains("[25] = {"), "{quests}");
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
}
