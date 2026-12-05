//! `relations <command>`: quest relationship inference. See the crate docs and RELATIONS.md.

use anyhow::{bail, Context, Result};
use relations::combine::CombineInput;
use relations::config::Config;
use relations::episode_store::EpisodeStore;
use relations::model::{CandidateFile, GroundTruth, QuestCatalog};
use relations::signals::{self, Scratch, SignalInput};
use relations::{catalog, combine, ingest, io, score};
use std::process::ExitCode;
use std::time::Instant;

// The system allocator, unlike the corrections extractor: decoding goes into a per-worker arena
// (see ingest), so few allocations reach it. On the full archive, ingest took 385 s and 8.1 GB with
// it against 435 s and 8.5 GB with mimalloc.

const USAGE: &str = "\
Usage: relations <command>

  pipeline             every step in order: ingest, catalog, signals, combine
  ingest               trace-data submissions -> the episode store (episodes/), episodes.jsonl and
                       the episode index (episodes.sqlite)
  catalog              QuestieDB -> catalog.json + groundtruth.json (runs QuestieDB's Lua loader)
  signal:<name>        one signal: episodes + catalog -> candidates/<name>.json
  combine              all candidates -> foreverQuestRelationTraces.lua, relations-review.md,
                       relations-meta.json
  score <signal> [--min-score N]
                       precision/recall of candidates/<signal>.json against the ground truth

Environment (the same as the TypeScript pipeline's):
  TRACE_DATA_DIR, QUESTIEDB_DIR, RELATIONS_TRACE_MODULES_DIR
  RELATIONS_DIR (working files, default .relations), RELATIONS_OUTPUT_DIR (default
  $RELATIONS_DIR/output), RELATIONS_REQUIRE_FOREVER_VERSION=1
  RELATIONS_INDEX_SORT_BYTES (default 128 MiB, two at most), RELATIONS_INDEX_CACHE_BYTES (default
  512 MiB): the episode index's sort buffers and SQLite's memory";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = Config::from_env(relations::now_iso());
    match run(&config, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: &Config, args: &[String]) -> Result<()> {
    let Some(command) = args.first() else {
        println!("{}", usage());
        return Ok(());
    };
    match command.as_str() {
        "pipeline" => pipeline(config),
        "ingest" => timed("ingest", || {
            let ingested = ingest::run(config)?;
            ingested.write(config)?;
            log_index(ingested.index.wait()?);
            Ok(())
        }),
        "catalog" => timed("catalog", || catalog::run(config)?.write(config)),
        "combine" => timed("combine", || {
            let catalog: QuestCatalog = io::read_json(&config.catalog(), "catalog")?;
            let ground_truth: GroundTruth = io::read_json(&config.ground_truth(), "catalog")?;
            let episodes = EpisodeStore::open(&config.episode_store())?;
            let candidate_files = io::read_candidate_files(&config.candidates_dir())?;
            let input = CombineInput {
                candidate_files,
                catalog: &catalog,
                ground_truth: &ground_truth,
                episodes: &episodes,
            };
            combine::run(config, input)?.write(config)
        }),
        "score" => {
            let signal = args.get(1).context("usage: score <signal> [--min-score N]")?;
            let min_score = match args.iter().position(|arg| arg == "--min-score") {
                Some(at) => args
                    .get(at + 1)
                    .and_then(|value| value.parse::<f64>().ok())
                    .context("--min-score needs a number")?,
                None => 0.0,
            };
            let file: CandidateFile = io::read_json(&config.candidates(signal), &format!("signal:{signal}"))?;
            let truth: GroundTruth = io::read_json(&config.ground_truth(), "catalog")?;
            let report = score::score_candidates(&file, &truth, min_score);
            io::write_json(&config.report(&format!("score-{signal}")), &report)?;
            println!("{}", score::format_score_report(&report));
            Ok(())
        }
        other => match other
            .strip_prefix("signal:")
            .and_then(|name| signals::registry().into_iter().find(|s| s.name() == name))
        {
            Some(signal) => timed(other, || {
                let catalog: QuestCatalog = io::read_json(&config.catalog(), "catalog")?;
                let episodes = EpisodeStore::open(&config.episode_store())?;
                let scratch = config.scratch()?;
                let input = SignalInput {
                    episodes: &episodes,
                    catalog: &catalog,
                    generated_at: &config.generated_at,
                    scratch: &scratch,
                };
                signals::run_one(signal, &input)?.write(config)?;
                remove_scratch(&scratch)
            }),
            None => bail!("unknown command {other:?}\n\n{}", usage()),
        },
    }
}

/// The usage text, with one line per registered signal.
fn usage() -> String {
    let signals: Vec<String> = signals::registry()
        .iter()
        .map(|s| format!("  signal:{:<15} {}", s.name(), s.describe()))
        .collect();
    format!("{USAGE}\n\nSignals:\n{}", signals.join("\n"))
}

fn log_index(summary: relations::index::IndexSummary) {
    eprintln!(
        "index: {} sessions of {} characters, {} quest rows, finished {:.0}s after the last episode",
        summary.sessions, summary.characters, summary.quest_rows, summary.finish_seconds
    );
}

fn timed(step: &str, work: impl FnOnce() -> Result<()>) -> Result<()> {
    let started = Instant::now();
    work().with_context(|| format!("{step} failed"))?;
    eprintln!("== {step} done in {:.1}s", started.elapsed().as_secs_f64());
    Ok(())
}

/// Every step in one process: each step's output goes straight to the next and is also written,
/// so a run can be inspected or resumed step by step.
fn pipeline(config: &Config) -> Result<()> {
    let started = Instant::now();
    let mut step = Instant::now();
    let mut done = |name: &str| {
        eprintln!("== {name} done in {:.1}s", step.elapsed().as_secs_f64());
        step = Instant::now();
    };

    let ingested = ingest::run(config).context("ingest failed")?;
    ingested.write(config)?;
    // The episode index is finished on its own thread while the next steps run; nothing below
    // reads it, so it is only waited for at the end.
    let ingest::IngestOutput { report, index } = ingested;
    // From here on the steps read the episodes from the store, one bucket at a time.
    drop(report);
    relations::release_freed_memory();
    let episodes = EpisodeStore::open(&config.episode_store())?;
    done("ingest");

    let cataloged = catalog::run(config).context("catalog failed")?;
    cataloged.write(config)?;
    done("catalog");

    // Combine gets the candidate files this run produced, not whatever candidates/ holds: a file an
    // earlier run left there must not count.
    let mut candidate_files = Vec::new();
    let scratch = config.scratch()?;
    let input = SignalInput {
        episodes: &episodes,
        catalog: &cataloged.catalog,
        generated_at: &config.generated_at,
        scratch: &scratch,
    };
    // Each signal's result is written before the next one runs; only its candidates are kept.
    signals::run_all(&input, |output| {
        output.write(config)?;
        candidate_files.push(output.candidates);
        Ok(())
    })?;
    remove_scratch(&scratch)?;
    done("signals");

    let input = CombineInput {
        candidate_files,
        catalog: &cataloged.catalog,
        ground_truth: &cataloged.ground_truth,
        episodes: &episodes,
    };
    combine::run(config, input).context("combine failed")?.write(config)?;
    done("combine");
    log_index(index.wait().context("episode index failed")?);
    done("index (waited for)");
    eprintln!("== pipeline done in {:.1}s", started.elapsed().as_secs_f64());
    Ok(())
}

/// Each signal removes what it spilled; the scratch directory then holds nothing, and goes too.
fn remove_scratch(scratch: &Scratch) -> Result<()> {
    match std::fs::remove_dir(&scratch.dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => removed.with_context(|| format!("removing {}", scratch.dir.display())),
    }
}
