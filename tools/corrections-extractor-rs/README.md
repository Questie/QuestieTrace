# corrections-extractor-rs

A Rust port of [corrections-extractor](../corrections-extractor/README.md): it reads the submissions of the trace archive, from the archive bucket, a directory of packs or a local [trace-data](https://github.com/Questie/trace-data) checkout, and writes the same Questie correction and translation modules. It keeps what it observed in each submission, so a run reads only the submissions that are new. See [DESIGN.md](DESIGN.md) for how it is built and what has to match the TypeScript tool.

Every tool for packs, the backfill and the compactor among them, is listed with its command in [PACKS.md](PACKS.md).

[FUTURE.md](FUTURE.md) lists the improvements still open (incremental relations runs, cooccurrence's memory, ...),
with the numbers behind them and when each becomes worth doing.

## Requirements

- Rust 1.89 or newer (`cargo`)

## Usage

```sh
cd tools/corrections-extractor-rs
cargo run --release -- --remote ovhcloud-uk:intake-archive-bucket   # the archive bucket
cargo run --release -- --trace-data ../../../trace-packs            # or a directory that holds packs/
cargo run --release -- --trace-data ../../../trace-data             # or a trace-data JSON checkout
cargo run --release -- --offline                                    # the output again, reading no archive
```

| Option | Default | |
|---|---|---|
| `--trace-data DIR` | `$TRACE_DATA_DIR` | The trace-data checkout to read, or a directory that holds `packs/` |
| `--remote REMOTE:BUCKET` | `$TRACE_REMOTE` | Read the packs from the archive bucket instead, without storing them: an rclone remote and the bucket, such as `ovhcloud-uk:intake-archive-bucket` |
| `--rclone-config FILE` | `$RCLONE_CONFIG`, or where rclone keeps it | The rclone configuration that holds the remote's key. rclone itself is not needed |
| `--offline` | | Read no archive: make the output again of what the store holds, as the archive was last listed |
| `--store DIR` | `$TRACE_STORE_DIR`, or `observation-store` | The observation store: where what is observed is kept between runs |
| `--output DIR` | `output`, or `output/sample-<PERCENT>` | Where the modules go |
| `--sample PERCENT` | `$EXTRACT_SAMPLE` | Only this percentage of submissions, the same ones every run (and the same ones as the TypeScript tool's sample) |
| `--threads N` | one per core | Threads that read, decode and observe, and that read the store. With `--remote` each downloads its own batches, so more threads than cores help when the download is what the run waits for |
| `--spill-dir DIR` | `<output>.spill`, beside the output | Where the observations of the fields with a custom merge go while the run lasts. It must be missing, empty, or left by a stopped run; it is emptied at the end, and removed if the run made it |
| `--spill-segment-mib N` | 256 | How much of one field's observations is merged at a time: memory follows it, at a few times as much |

While a run replays, the fold's observations need about 50 KB of disk per submission (30 GB for 600k), plus room for one copy of the largest field while it is split into segments; each field's file is deleted once merged. Memory stays at a few GB whatever the size of the archive, except that one entity's observations are always merged together.

### A run in two steps

A run **observes** the submissions it has not observed before, keeps what it observed in the observation store, and then **replays** the store into the output. What it costs depends on what changed since the last run:

| What changed | What a run does | 1% sample (6,698 submissions) |
|---|---|---|
| Nothing was observed yet, or the code that observes changed | Reads and observes every submission | 54 s |
| New submissions arrived | Reads and observes those, replays everything | 4 to 6 s, plus the new ones (6 s from the bucket for a 0.2% sample) |
| A merge or a writer changed (`--offline`) | Replays everything, reads no archive | 4 s |

On the whole archive (667,424 submissions on 2026-12-07), with 16 threads on a machine that was doing other work: a run that finds nothing new took 6 minutes and `--offline` 5, in 2.7 GB of memory. Observing took up to 9 GB of memory on 28 threads and 5 GB on 16; a first run was not timed from start to end.

- **The store** is a directory (`--store`), with one SQLite file per version of the code that observes. That version is a hash of the code of the `corrections-observe`, `trace-data` and `spill` crates without their tests, comments and formatting, so a change to a merge, a writer, a test or a comment keeps the store, and a change to an observer starts another file (`observations-<layout>-<version>.sqlite3`). The file of the version used last before is kept for going back to it, however long ago that was; any other is removed once no run used it for 14 days. A run says how many such files there are and how much they take. The whole archive takes 13.9 GB, the 1% sample 134 MB.
- **A run stops and goes on.** What was observed is written as the run goes: a run that is stopped, or killed, or whose download fails, observes the rest the next time.
- **`--offline`** makes the output of the archive as it was last listed, without contacting it, and says which archive that was and when. It refuses a store that lacks some of those submissions, as after a run that stopped, or a smaller sample.
- **One store serves every sample and every copy of the archive.** An entry belongs to a submission's name and content, so the bucket, a mirror of it on disk and any `--sample` share theirs.
- **A submission that left the archive**, or changed, is simply no longer used; nothing else is observed again for it. A submission that could not be read is read again by every run with the archive: the cause may be gone.

### Where the archive is read from

Every accepted submission is in `packs/` of the London archive bucket `intake-archive-bucket`, about 425 GiB on 2026-12-05; the compactor adds about one pack an hour. A run reads them in one of two ways, both with a personal read-only key in an rclone configuration (trace-intake's [docs/dataset.md](https://github.com/Questie/trace-intake/blob/ovh-migration/docs/dataset.md#packs) has the key and the remote):

- **From the bucket, storing none of it.** The run downloads the indexes of the packs that are new, which it keeps beside the store (`pack-indexes/`, 76 MB), then the submissions it has yet to observe, and writes none of those to disk: only what it observed. The first run takes as long as the download of the whole archive; the next ones download what is new. A sample downloads only its submissions (`--sample 1` is about 1% of the bytes).

  ```sh
  target/release/corrections-extractor-rs --remote ovhcloud-uk:intake-archive-bucket --output output
  ```

  A download that fails after its retries, or a pack the compactor rewrote while the run read it, ends the run and keeps the previous output: run it again, and it goes on where it stopped.

- **From a mirror on disk.** Sync the packs once, then pass the directory that holds `packs/`. Why the sync compares sizes is in the same document.

  ```sh
  rclone sync ovhcloud-uk:intake-archive-bucket/packs ../../../trace-packs/packs \
    --fast-list --size-only --transfers 8 --max-delete 50
  ```

Traces the compactor has not packed yet, those of about the last 48 hours in `loose/`, are in neither.

The output files are those of the TypeScript tool: `forever{Npc,Quest,Item,Object}Traces.lua`, `foreverQuestDynamicTraces.lua`, `killCredit-review.json`, `xpDB-traces.lua`, `lookup{Npcs,Quests,Items,Objects}/<locale>.lua` and `meta.json`, which is written last and marks a complete run.

## Parity with the TypeScript tool

```sh
TRACE_DATA_DIR=../../../trace-data scripts/parity.sh 1
```

runs both tools on the same 1% sample and diffs every output file; only the generation timestamps may differ. Run it after any change to observers, merges or writers.

To port the TypeScript tool's newer changes, follow [PARITY.md](PARITY.md).

## Development

CI (`rust-tests` in `.github/workflows/ci.yml`) runs these on every push, with Rust 1.95.0:

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Tests that need a QuestieDB checkout and Lua 5.1, or an S3 server, are `#[ignore]`d with the reason;
run them with `cargo test -- --ignored` where those exist.

Two tests check that the archive bucket answers the way the bucket reader reads it. They only list
and download, a few megabytes, with the key of your rclone configuration:

```sh
TRACE_PACK_TEST_REMOTE=ovhcloud-uk:intake-archive-bucket cargo test -p trace-pack provider -- --ignored
```

To see where a run holds its memory, `scripts/measure-memory.sh OUTDIR -- <command>` records the
peak and, every 2 seconds, the memory next to the step the command was at.
