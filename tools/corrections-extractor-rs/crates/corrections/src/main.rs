//! `corrections-extractor-rs`: extracts Questie corrections and translations from a trace-data
//! checkout, a directory of packs, or the packs of the archive bucket. See README.md.

use corrections::run::{run, Options};
use std::sync::Arc;
use trace_pack::source::Archive;

/// Decoding allocates many small values on every thread; the system allocator contends on them.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// `mi_option_purge_delay` in mimalloc v3's `mi_option_e` (include/mimalloc.h); libmimalloc-sys
/// names no constant for it.
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
/// Every submission allocates and frees its decoded sessions: purging freed memory after
/// mimalloc's default 1 s made the OS fault it back in constantly. Measured on a 5% sample:
/// 10 s cuts the run by 10% for 18% more peak memory; never purging gains 2% more for 30%.
const PURGE_DELAY_MS: std::os::raw::c_long = 10_000;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "\
Usage: corrections-extractor-rs [--trace-data DIR | --remote REMOTE:BUCKET | --offline]
                                [--store DIR] [--output DIR] [--sample PERCENT] [--threads N]
                                [--rclone-config FILE] [--spill-dir DIR] [--spill-segment-mib N]
                                [--parquet] [--parquet-dir DIR]

A run observes the submissions of the archive that it has not observed before, keeps what it
observed in the store, and makes its output of the store.

  --trace-data DIR   trace-data checkout, or a directory that holds packs/
                     (default: $TRACE_DATA_DIR)
  --remote REMOTE:BUCKET
                     read the packs from the archive bucket instead, without storing them:
                     an rclone remote and the bucket, such as
                     ovhcloud-uk:intake-archive-bucket (default: $TRACE_REMOTE). A sample
                     downloads only its submissions
  --rclone-config FILE
                     the rclone configuration that holds the remote's key (default:
                     $RCLONE_CONFIG, or where rclone keeps it). rclone itself is not needed
  --offline          read no archive: make the output again of what the store holds, as the
                     archive was last listed. For a change to a merge or a writer
  --store DIR        the observation store: where what is observed is kept between runs
                     (default: $TRACE_STORE_DIR, or observation-store). About 14 GB for the whole
                     archive. A change to what is observed starts it anew
  --output DIR       where the modules go (default: output, or output/sample-<PERCENT>)
  --sample PERCENT   only this percentage of submissions, the same ones every run
                     (default: $EXTRACT_SAMPLE)
  --threads N        threads that read, decode and observe (default: one per core). With
                     --remote each downloads its own batches: more threads than cores help
                     when the download is what the run waits for
  --stats            log approximately how much memory the fold holds per field
  --spill-dir DIR    where the observations are written while the run lasts: about 50 KB per
                     submission, plus a copy of the largest field while it is split. It must be
                     missing, empty or left by a stopped run; it is emptied at the end
                     (default: the output directory's name plus .spill, beside it)
  --spill-segment-mib N
                     MiB of a field's observations merged at a time: memory follows it, at a
                     few times as much (default: 256)
  --parquet          also write what was observed in every replayed session as Parquet, with a
                     views.sql for DuckDB (duckdb -init views.sql in that directory)
  --parquet-dir DIR  where --parquet writes, and implies it (default: the output directory)

Usage: corrections-extractor-rs --observer-version
  prints the version of the code that observes, which names the store's file";

struct Args {
    /// None with --offline.
    archive: Option<Archive>,
    store: PathBuf,
    output: PathBuf,
    sample_percent: Option<f64>,
    threads: Option<usize>,
    stats: bool,
    spill_dir: Option<PathBuf>,
    segment_mib: Option<u64>,
    /// Where the Parquet files go; None for none.
    parquet: Option<PathBuf>,
}

fn parse_sample(value: &str) -> Result<f64, String> {
    let percent: f64 = value.parse().map_err(|_| format!("--sample must be a percentage (got \"{value}\")"))?;
    if !(percent > 0.0 && percent <= 100.0) {
        return Err(format!("--sample must be above 0 and at most 100 (got \"{value}\")"));
    }
    Ok(percent)
}

/// An archive as named on the command line or in the environment: a directory, a remote.
type NamedArchive = (Option<PathBuf>, Option<String>);

/// The archive the flags name, or else the environment. One of a kind names it; a flag is
/// taken over the environment, so a directory given on the command line reads that directory
/// whatever TRACE_REMOTE is set to.
fn archive_of(flags: NamedArchive, environment: NamedArchive, rclone_config: Option<PathBuf>) -> Result<Archive, String> {
    let (directory, remote) = match flags {
        (None, None) => environment,
        flags => flags,
    };
    match (directory, remote) {
        (Some(directory), None) => Ok(Archive::Directory(directory)),
        (None, Some(remote)) => {
            let bucket = trace_pack::remote::open(&remote, rclone_config.as_deref()).map_err(|error| format!("--remote {remote}: {error:#}"))?;
            Ok(Archive::Bucket(Arc::new(bucket)))
        }
        (Some(_), Some(_)) => Err(format!(
            "Name one archive: a directory (--trace-data, TRACE_DATA_DIR) or a bucket (--remote, TRACE_REMOTE), not both.\n\n{USAGE}"
        )),
        (None, None) => Err(format!(
            "Set --trace-data or TRACE_DATA_DIR to a trace-data checkout or a directory of packs, or --remote or TRACE_REMOTE to the archive bucket.\n\n{USAGE}"
        )),
    }
}

fn parse_args() -> Result<Args, String> {
    let mut trace_data = None;
    let mut remote = None;
    let mut rclone_config = None;
    let mut output = None;
    let mut sample_percent = match std::env::var("EXTRACT_SAMPLE") {
        Ok(value) if !value.is_empty() => Some(parse_sample(&value)?),
        _ => None,
    };
    let mut threads = None;
    let mut stats = false;
    let mut offline = false;
    let mut store = None;
    let mut spill_dir = None;
    let mut segment_mib = None;
    let mut parquet = false;
    let mut parquet_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--trace-data" => trace_data = Some(PathBuf::from(value()?)),
            "--remote" => remote = Some(value()?),
            "--rclone-config" => rclone_config = Some(PathBuf::from(value()?)),
            "--output" => output = Some(PathBuf::from(value()?)),
            "--sample" => sample_percent = Some(parse_sample(&value()?)?),
            "--threads" => {
                let raw = value()?;
                threads = Some(raw.parse().map_err(|_| format!("--threads must be a whole number (got \"{raw}\")"))?);
            }
            "--stats" => stats = true,
            "--offline" => offline = true,
            "--store" => store = Some(PathBuf::from(value()?)),
            "--spill-dir" => spill_dir = Some(PathBuf::from(value()?)),
            "--spill-segment-mib" => {
                let raw = value()?;
                // Kept in MiB, so that it converts to bytes without overflowing.
                let mib = raw.parse::<u64>().ok().filter(|&mib| (1..=1 << 30).contains(&mib));
                segment_mib = Some(mib.ok_or_else(|| format!("--spill-segment-mib must be a whole number from 1 to 1073741824 (got \"{raw}\")"))?);
            }
            "--parquet" => parquet = true,
            "--parquet-dir" => parquet_dir = Some(PathBuf::from(value()?)),
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("Unknown argument {other}\n\n{USAGE}")),
        }
    }
    let from_environment = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let environment = (
        from_environment("TRACE_DATA_DIR").map(PathBuf::from),
        from_environment("TRACE_REMOTE").map(|remote| remote.to_string_lossy().into_owned()),
    );
    // Without the archive nothing of it is opened: not even its key is looked for.
    let archive = if offline {
        None
    } else {
        Some(archive_of((trace_data, remote), environment, rclone_config)?)
    };
    let store = store
        .or_else(|| from_environment("TRACE_STORE_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("observation-store"));
    // A sample gets its own output, so it never replaces the full one.
    let output = output.unwrap_or_else(|| match sample_percent {
        Some(percent) => PathBuf::from("output").join(format!("sample-{percent}")),
        None => PathBuf::from("output"),
    });
    let parquet = parquet_dir.or_else(|| parquet.then(|| output.clone()));
    Ok(Args {
        archive,
        store,
        output,
        sample_percent,
        threads,
        stats,
        spill_dir,
        segment_mib,
        parquet,
    })
}

/// `<output>.spill` beside the output directory: on the same disk, and never inside the output.
fn default_spill_dir(output: &std::path::Path) -> Result<PathBuf, String> {
    let name = output
        .file_name()
        .ok_or_else(|| format!("{} has no name to put the spill directory beside: set --spill-dir", output.display()))?;
    let mut spill = name.to_owned();
    spill.push(".spill");
    Ok(output.with_file_name(spill))
}

fn main() -> ExitCode {
    // SAFETY: sets a process-wide allocator option before any other thread exists.
    unsafe { libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, PURGE_DELAY_MS) };
    if std::env::args().nth(1).as_deref() == Some("--observer-version") {
        println!("{}", corrections_observe::OBSERVER_VERSION);
        return ExitCode::SUCCESS;
    }
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let threads = args.threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
    let spill_dir = match args.spill_dir.clone().map_or_else(|| default_spill_dir(&args.output), Ok) {
        Ok(dir) => dir,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let started = Instant::now();
    let options = Options {
        archive: args.archive,
        store: args.store,
        output: args.output.clone(),
        sample_percent: args.sample_percent,
        threads,
        stats: args.stats,
        spill_dir,
        segment_bytes: args.segment_mib.map_or(corrections::spilled::SEGMENT_BYTES, |mib| mib << 20),
        parquet: args.parquet,
    };
    match run(&options, &|line| eprintln!("{line}")) {
        Ok(meta) => {
            let seconds = started.elapsed().as_secs();
            let took = if seconds < 60 {
                format!("{seconds}s")
            } else {
                format!("{}m {}s", seconds / 60, seconds % 60)
            };
            println!(
                "Extracted {} session(s) from {} submission(s) into {} in {took}",
                meta.session_count,
                meta.submission_count,
                args.output.display()
            );
            for skipped in &meta.skipped_files {
                eprintln!("Skipped {}: {}", skipped.name, skipped.error);
            }
            if !meta.unofficial_files.is_empty() {
                let meta_path = args.output.join("meta.json");
                let contributors: std::collections::HashSet<_> = meta.unofficial_files.iter().filter_map(|file| file.contributor.as_deref()).collect();
                eprintln!(
                    "{} submission(s) of {} contributor(s) left out as sent from an unofficial server (reasons in {})",
                    meta.unofficial_files.len(),
                    contributors.len(),
                    std::path::absolute(&meta_path).unwrap_or(meta_path).display()
                );
            }
            if !meta.partial_files.is_empty() {
                let meta_path = args.output.join("meta.json");
                eprintln!(
                    "{} submission(s) partly decoded (details in {})",
                    meta.partial_files.len(),
                    std::path::absolute(&meta_path).unwrap_or(meta_path).display()
                );
            }
            if !meta.items_missing_from_csv.is_empty() {
                let shown: Vec<String> = meta
                    .items_missing_from_csv
                    .iter()
                    .take(20)
                    .map(|item| format!("{} ({})", item.id, item.locales.join(", ")))
                    .collect();
                let more = if meta.items_missing_from_csv.len() > 20 { ", ..." } else { "" };
                let meta_path = args.output.join("meta.json");
                eprintln!(
                    "{} item(s) have no name in the ItemSparse CSV of at least one locale, which uses their trace name instead, the CSVs may need an update: {}{more} (full list in {})",
                    meta.items_missing_from_csv.len(),
                    shown.join(", "),
                    std::path::absolute(&meta_path).unwrap_or(meta_path).display()
                );
            }
            if meta.duplicate_sessions_skipped > 0 {
                println!(
                    "Ignored {} older copies of sessions that later submissions exported again (the newest copy is used)",
                    meta.duplicate_sessions_skipped
                );
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The archive named, as a word, or the start of why none was.
    fn named(flags: (Option<&str>, Option<&str>), environment: (Option<&str>, Option<&str>)) -> String {
        let of = |(directory, remote): (Option<&str>, Option<&str>)| (directory.map(PathBuf::from), remote.map(str::to_owned));
        // No rclone configuration is there: a remote is named, and then fails to open.
        match archive_of(of(flags), of(environment), Some(PathBuf::from("/nowhere/rclone.conf"))) {
            Ok(Archive::Directory(directory)) if directory == Path::new("packs-here") => "the directory".into(),
            Ok(_) => "another archive".into(),
            Err(message) => message.split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        }
    }

    #[test]
    fn a_flag_names_the_archive_whatever_the_environment_says() {
        let (directory, remote) = (Some("packs-here"), Some("ovhcloud-uk:bucket"));
        assert_eq!(named((directory, None), (None, None)), "the directory");
        assert_eq!(named((None, None), (directory, None)), "the directory");
        // The other kind in the environment is not a second archive.
        assert_eq!(named((directory, None), (None, remote)), "the directory");
        assert_eq!(named((None, remote), (directory, None)), "--remote ovhcloud-uk:bucket: reading");
        assert_eq!(named((None, None), (None, remote)), "--remote ovhcloud-uk:bucket: reading");
        // Two at one level are a question, not a choice.
        assert_eq!(named((directory, remote), (None, None)), "Name one archive:");
        assert_eq!(named((None, None), (directory, remote)), "Name one archive:");
        assert_eq!(named((None, None), (None, None)), "Set --trace-data or");
    }
}
