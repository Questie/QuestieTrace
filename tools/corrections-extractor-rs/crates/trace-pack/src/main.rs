//! Builds packs from a local trace-data checkout and checks them against it.
//!
//! This is the tool for developing the pack format and for the backfill's dry runs. It reads
//! `<trace-data>/submissions/<yyyy-mm>/*.json` and writes one pack per hour received.

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use trace_data::source::{in_sample, list_submissions, SubmissionFile};
use trace_pack::pack::{build_frame, check_against_file, FrameReport, PackOptions, PackReader, PackWriter, Scratch};
use trace_pack::record::Encoding;
use trace_pack::source::StoredSubmission;
use trace_pack::values::{EncodeStats, TpPolicy};

const USAGE: &str = "\
usage:
  trace-pack build  --trace-data DIR --out DIR [--only PREFIX] [--limit N] [--level N]
                    [--exact] [--exact-tp | --tp-schema N,N,...]
  trace-pack verify --trace-data DIR --packs DIR [--only PREFIX] [--exact-tp | --tp-schema N,N,...]
  trace-pack list   PACK
  trace-pack list   --trace-data DIR
  trace-pack unpack --trace-data DIR --out DIR [--only PREFIX] [--sample PERCENT]
                    [--id ID]... [--ids FILE]

build   writes DIR/packs/YYYY/MM/DD/HH-1.pack, one per hour received. It never
        replaces a pack that exists.
        --only PREFIX    only submissions whose key starts with it, such as 2026-11/2026-11-08_18
        --limit N        at most N submissions, the newest first
        --exact          no value encoding: every export stored as inflated
        --exact-tp       keep every tp as recorded. By default tp is rounded to whole
                         microseconds in every session where that changes no comparison
        --tp-schema ...  round tp only in sessions of these schemaVersions
        With --only or --limit a pack can hold part of its hour: for trying things out only.
verify  compares every submission in the packs under DIR with its file, and requires every
        submission of the checkout (or of --only) to be in exactly one pack.
        --exact-tp, --tp-schema ...  what the packs were built with; tp rounded elsewhere fails
list    prints a pack's index. With --trace-data, every submission of DIR (packs/ or a
        checkout) once, in key order, one line each: key, submission id, contributor id and
        when it was received, separated by tabs. Only the packs' indexes are read. For a
        checkout the id is the one in the file's name, and the last two are empty: files
        are not opened.
unpack  writes the submissions of DIR (packs/ or a checkout, as the extractors' TRACE_DATA_DIR)
        to OUT/submissions/<key>, a checkout the TypeScript extractor can read. Each file reads
        as the submission does from its pack: tp rounded where the pack rounded it. It never
        replaces a file: one that is there with the same bytes is left as it is, so a run can be
        repeated into OUT to add to it, and one with other bytes is an error.
        --only PREFIX    only submissions whose key starts with it
        --sample PERCENT only the submissions in the extractors' EXTRACT_SAMPLE of that size
        --id ID          only the submission with this id, as the extractors read it: the
                         file's id, else the one in its name. In a checkout, the id in its
                         name: that is all it lists. Give it again for more.
        --ids FILE       only the submissions with the ids in FILE, one per line
        An id that no submission has is an error, and nothing is written. --id and --ids
        are not given with --only or --sample.";

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("build") => build(&Arguments::parse(&arguments[1..])?),
        Some("verify") => verify(&Arguments::parse(&arguments[1..])?),
        Some("list") => match arguments.get(1).map(String::as_str) {
            Some("--trace-data") => list_all(&Arguments::parse(&arguments[1..])?),
            pack => list(pack.context(USAGE)?.as_ref()),
        },
        Some("unpack") => unpack(&Arguments::parse(&arguments[1..])?),
        _ => bail!(USAGE),
    }
}

#[derive(Default)]
struct Arguments {
    trace_data: Option<PathBuf>,
    out: Option<PathBuf>,
    packs: Option<PathBuf>,
    only: Option<String>,
    limit: Option<usize>,
    sample: Option<f64>,
    /// `--id` and `--ids`. None when neither is given; a file of no ids chooses no submission.
    ids: Option<BTreeSet<String>>,
    options: PackOptions,
}

impl Arguments {
    fn parse(arguments: &[String]) -> Result<Arguments> {
        let mut parsed = Arguments::default();
        let mut rest = arguments.iter();
        while let Some(flag) = rest.next() {
            let mut value = || rest.next().with_context(|| format!("{flag} needs a value\n{USAGE}"));
            match flag.as_str() {
                "--trace-data" => parsed.trace_data = Some(value()?.into()),
                "--out" => parsed.out = Some(value()?.into()),
                "--packs" => parsed.packs = Some(value()?.into()),
                "--only" => parsed.only = Some(value()?.clone()),
                "--limit" => parsed.limit = Some(value()?.parse().context("--limit")?),
                "--sample" => {
                    let percent: f64 = value()?.parse().context("--sample")?;
                    if !(percent > 0.0 && percent <= 100.0) {
                        bail!("--sample must be a percentage above 0 and at most 100");
                    }
                    parsed.sample = Some(percent);
                }
                "--id" => {
                    parsed.ids.get_or_insert_default().insert(value()?.clone());
                }
                "--ids" => {
                    let path = value()?;
                    let listed = std::fs::read_to_string(path).with_context(|| format!("--ids {path}"))?;
                    let ids = listed.lines().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
                    parsed.ids.get_or_insert_default().extend(ids);
                }
                "--level" => parsed.options.level = value()?.parse().context("--level")?,
                "--exact" => parsed.options.value_encoding = false,
                "--exact-tp" => parsed.options.tp = TpPolicy::Off,
                "--tp-schema" => {
                    let versions = value()?
                        .split(',')
                        .map(|version| version.trim().parse())
                        .collect::<Result<_, _>>()
                        .context("--tp-schema")?;
                    parsed.options.tp = TpPolicy::SchemaVersions(versions);
                }
                _ => bail!("unknown option {flag}\n{USAGE}"),
            }
        }
        Ok(parsed)
    }

    /// The checkout's submissions that `--only` selects, newest first.
    fn selected_files(&self) -> Result<Vec<SubmissionFile>> {
        let trace_data = self.trace_data.as_deref().context(USAGE)?;
        let mut files = list_submissions(trace_data).with_context(|| format!("listing {}", trace_data.display()))?;
        if let Some(prefix) = &self.only {
            files.retain(|file| file.key.starts_with(prefix.as_str()));
        }
        Ok(files)
    }
}

// ---- build ----

/// The hour a submission was received, from its key `<yyyy-mm>/<yyyy-mm-dd>_<hhmmss>Z_<id>.json`:
/// `(yyyy, mm, dd, hh)`. None for a key of another shape.
fn received_hour(key: &str) -> Option<(&str, &str, &str, &str)> {
    let name = key.rsplit('/').next()?;
    let stamp = name.get(..13)?.as_bytes();
    let shaped = stamp.iter().enumerate().all(|(index, byte)| match index {
        4 | 7 => *byte == b'-',
        10 => *byte == b'_',
        _ => byte.is_ascii_digit(),
    });
    shaped.then(|| (&name[..4], &name[5..7], &name[8..10], &name[11..13]))
}

#[derive(Default)]
struct Totals {
    submissions: u64,
    kept_whole: u64,
    exports: [u64; 3],
    file_bytes: u64,
    cbor_bytes: u64,
    pack_bytes: u64,
    fallbacks: Vec<String>,
    values: EncodeStats,
}

impl Totals {
    fn add(&mut self, report: &FrameReport, encodings: &[Encoding]) {
        self.submissions += 1;
        self.file_bytes += report.file_bytes;
        self.cbor_bytes += report.cbor_bytes;
        self.fallbacks.extend(report.value_fallbacks.iter().cloned());
        self.values.add(&report.values);
        for encoding in encodings {
            self.exports[*encoding as usize] += 1;
        }
        self.kept_whole += encodings.contains(&Encoding::Raw) as u64;
    }
}

fn build(arguments: &Arguments) -> Result<()> {
    let out = arguments.out.as_deref().context(USAGE)?;
    let started = Instant::now();

    // Which submissions, grouped by the hour they were received.
    let mut files = arguments.selected_files()?;
    files.truncate(arguments.limit.unwrap_or(usize::MAX));
    let mut hours: BTreeMap<(&str, &str, &str, &str), Vec<&SubmissionFile>> = BTreeMap::new();
    for file in &files {
        let hour = received_hour(&file.key).with_context(|| format!("{}: the key does not start with the time received", file.key))?;
        hours.entry(hour).or_default().push(file);
    }

    let mut totals = Totals::default();
    for ((year, month, day, hour), mut files) in hours {
        let directory = out.join("packs").join(year).join(month).join(day);
        let path = directory.join(format!("{hour}-1.pack"));
        if path.exists() {
            bail!("{} exists already; a pack is never replaced", path.display());
        }
        files.sort_by(|a, b| a.key.cmp(&b.key));

        // Frames are built on every core; the pack takes them in key order.
        let frames = files
            .par_iter()
            .map_init(Scratch::new, |scratch, file| {
                let bytes = std::fs::read(&file.path).map_err(|error| format!("{}: {error}", file.key))?;
                build_frame(&file.key, &bytes, &arguments.options, scratch)
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(anyhow::Error::msg)?;

        let mut writer = PackWriter::new();
        for frame in frames {
            let encodings: Vec<Encoding> = frame.entry.exports.iter().map(|(encoding, _)| *encoding).collect();
            totals.add(&frame.report, &encodings);
            writer.add(frame);
        }
        let pack = writer.finish(arguments.options.level).map_err(anyhow::Error::msg)?;
        totals.pack_bytes += pack.len() as u64;
        write_new(&directory, &path, &pack)?;
        println!("{}  {} submissions  {:.1} MiB", path.display(), files.len(), mib(pack.len() as u64));
    }
    print_totals(&totals, started);
    Ok(())
}

/// Writes a pack that must not exist yet. It is written and flushed under another name first
/// and then linked into place, so a pack under its own name is always complete, and an
/// existing one is never replaced: linking fails if the name is taken.
fn write_new(directory: &Path, path: &Path, pack: &[u8]) -> Result<()> {
    std::fs::create_dir_all(directory)?;
    let unfinished = path.with_extension("pack.part");
    let mut file = File::create(&unfinished)?;
    file.write_all(pack)?;
    file.sync_all()?;
    std::fs::hard_link(&unfinished, path).with_context(|| format!("{} exists already; a pack is never replaced", path.display()))?;
    std::fs::remove_file(&unfinished)?;
    File::open(directory)?.sync_all()?;
    Ok(())
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        100.0 * part as f64 / whole as f64
    }
}

fn print_totals(totals: &Totals, started: Instant) {
    let values = &totals.values;
    println!();
    println!("submissions        {}  ({} kept whole)", totals.submissions, totals.kept_whole);
    println!(
        "exports            {} value-encoded, {} exact",
        totals.exports[Encoding::Value as usize],
        totals.exports[Encoding::Exact as usize]
    );
    println!("JSON               {:.1} MiB", mib(totals.file_bytes));
    println!("CBOR               {:.1} MiB", mib(totals.cbor_bytes));
    println!(
        "packs              {:.1} MiB  ({:.1}% of JSON)",
        mib(totals.pack_bytes),
        percent(totals.pack_bytes, totals.file_bytes)
    );
    println!("in value-encoded exports:");
    for (name, field) in [("tp", 0), ("t", 1), ("x", 2), ("y", 3)] {
        let (converted, floats) = (values.converted[field], values.floats[field]);
        println!(
            "  {name:<2} floats        {converted} converted of {floats} ({:.2}%)",
            percent(converted, floats)
        );
    }
    let [policy, shape, range, order] = values.tp_sessions_kept;
    println!("  sessions         {}", values.sessions);
    println!(
        "  tp per session   {} rounded; kept as floats: {policy} by policy, {shape} by shape, {range} out of range, {order} by order",
        values.tp_sessions_converted
    );
    println!("value fallbacks    {}", totals.fallbacks.len());
    for fallback in totals.fallbacks.iter().take(20) {
        println!("  {fallback}");
    }
    println!("elapsed            {:.1} s", started.elapsed().as_secs_f64());
}

// ---- verify ----

fn pack_files(directory: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            pack_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "pack") {
            found.push(path);
        }
    }
    Ok(())
}

fn verify(arguments: &Arguments) -> Result<()> {
    let trace_data = arguments.trace_data.as_deref().context(USAGE)?;
    let policy = &arguments.options.tp;
    let mut packs = Vec::new();
    pack_files(arguments.packs.as_deref().context(USAGE)?, &mut packs)?;
    packs.sort();
    if packs.is_empty() {
        bail!("no packs to verify");
    }

    // Every submission in every pack, against its file.
    let mut failures = Vec::new();
    let mut packed: HashMap<String, u32> = HashMap::new();
    for path in &packs {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let reader = PackReader::open(&bytes).map_err(|message| anyhow::anyhow!("{}: {message}", path.display()))?;
        let results: Vec<Result<(), String>> = (0..reader.entries().len())
            .into_par_iter()
            .map_init(Scratch::new, |scratch, index| {
                let entry = &reader.entries()[index];
                let file = std::fs::read(trace_data.join("submissions").join(&entry.name)).map_err(|error| format!("{}: {error}", entry.name))?;
                let record = reader.record(index)?;
                check_against_file(&record, entry, &file, policy, scratch).map_err(|message| format!("{}: {message}", entry.name))
            })
            .collect();
        failures.extend(results.into_iter().filter_map(Result::err));
        for entry in reader.entries() {
            *packed.entry(entry.name.clone()).or_default() += 1;
        }
    }

    // Completeness: each selected submission in exactly one pack, and nothing else in them.
    let expected = arguments.selected_files()?;
    for file in &expected {
        match packed.remove(&file.key) {
            Some(1) => {}
            Some(count) => failures.push(format!("{}: in {count} packs", file.key)),
            None => failures.push(format!("{}: in no pack", file.key)),
        }
    }
    failures.extend(packed.keys().map(|name| format!("{name}: in a pack, but not among the submissions to verify")));
    failures.sort();

    println!("{} packs, {} submissions expected, {} problems", packs.len(), expected.len(), failures.len());
    for failure in failures.iter().take(50) {
        println!("  {failure}");
    }
    if !failures.is_empty() {
        bail!("the packs do not match the checkout");
    }
    Ok(())
}

// ---- list ----

fn list(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let reader = PackReader::open(&bytes).map_err(anyhow::Error::msg)?;
    for entry in reader.entries() {
        let encodings: Vec<&str> = entry
            .exports
            .iter()
            .map(|(encoding, _)| match encoding {
                Encoding::Raw => "raw",
                Encoding::Exact => "exact",
                Encoding::Value => "value",
            })
            .collect();
        println!(
            "{}\t{}\t{}\t{}\t{}",
            entry.name,
            entry.offset,
            entry.length,
            entry.received_at,
            encodings.join(",")
        );
    }
    Ok(())
}

fn list_all(arguments: &Arguments) -> Result<()> {
    let from = arguments.trace_data.as_deref().context(USAGE)?;
    let mut listing = trace_pack::source::list(from).with_context(|| format!("listing {}", from.display()))?;
    listing.sort_by(|a, b| a.key.cmp(&b.key));
    let mut out = BufWriter::new(std::io::stdout().lock());
    for stored in &listing {
        let (contributor_id, received_at) = (stored.contributor_id().unwrap_or_default(), stored.received_at().unwrap_or_default());
        writeln!(out, "{}\t{}\t{contributor_id}\t{received_at}", stored.key, stored.submission_id())?;
    }
    out.flush()?;
    Ok(())
}

// ---- unpack ----

fn unpack(arguments: &Arguments) -> Result<()> {
    let from = arguments.trace_data.as_deref().context(USAGE)?;
    let out = arguments.out.as_deref().context(USAGE)?.join("submissions");
    if arguments.ids.is_some() && (arguments.only.is_some() || arguments.sample.is_some()) {
        bail!("--id and --ids choose submissions on their own: not with --only or --sample");
    }
    let started = Instant::now();
    let listing = trace_pack::source::list(from).with_context(|| format!("listing {}", from.display()))?;
    let chosen = chosen(arguments, listing).with_context(|| format!("choosing the submissions of {}", from.display()))?;
    let unpacked = trace_pack::unpack::write_files(&chosen, &out)?;
    println!(
        "{} submissions to {}: {} written ({:.1} MB), {} there already, in {:.0}s",
        chosen.len(),
        out.display(),
        unpacked.written,
        unpacked.written_bytes as f64 / 1e6,
        unpacked.already_there,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// The submissions of `listing` that unpack's options choose.
fn chosen(arguments: &Arguments, mut listing: Vec<StoredSubmission>) -> Result<Vec<StoredSubmission>> {
    if let Some(ids) = &arguments.ids {
        return trace_pack::unpack::with_ids(listing, ids);
    }
    if let Some(prefix) = &arguments.only {
        listing.retain(|submission| submission.key.starts_with(prefix.as_str()));
    }
    if let Some(percent) = arguments.sample {
        listing.retain(|submission| in_sample(&submission.key, percent));
    }
    Ok(listing)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ids file in a directory of its own, removed when the test ends.
    struct IdsFile(PathBuf);

    impl IdsFile {
        fn new(test: &str, text: &str) -> Self {
            let directory = std::env::temp_dir().join(format!("trace-pack-main-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("ids"), text).unwrap();
            IdsFile(directory)
        }

        fn arguments(&self) -> Arguments {
            Arguments::parse(&["--ids".to_owned(), self.0.join("ids").display().to_string()]).unwrap()
        }
    }

    impl Drop for IdsFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Files of a checkout, which have the ids in their names; they are not read.
    fn listing(ids: &[&str]) -> Vec<StoredSubmission> {
        let key = |id: &str| format!("2026-11/2026-11-08_180000Z_{id}.json");
        ids.iter().map(|id| StoredSubmission::file(key(id), PathBuf::from(key(id)))).collect()
    }

    #[test]
    fn an_ids_file_has_one_id_on_each_line_whatever_ends_its_lines() {
        let file = IdsFile::new("lines", "aaa\r\n\n  ccc \nccc\n");

        let chosen = chosen(&file.arguments(), listing(&["ddd", "ccc", "bbb", "aaa"])).unwrap();

        let keys: Vec<&str> = chosen.iter().map(|stored| stored.key.as_str()).collect();
        assert_eq!(keys, ["2026-11/2026-11-08_180000Z_ccc.json", "2026-11/2026-11-08_180000Z_aaa.json"]);
    }

    /// Not every submission: of the archive, that is hundreds of gigabytes.
    #[test]
    fn an_ids_file_without_ids_chooses_no_submission() {
        let file = IdsFile::new("empty", "\n");

        assert!(chosen(&file.arguments(), listing(&["aaa"])).unwrap().is_empty());
    }
}
