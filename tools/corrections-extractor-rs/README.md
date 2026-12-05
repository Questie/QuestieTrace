# corrections-extractor-rs

A Rust port of [corrections-extractor](../corrections-extractor/README.md): it reads every submission of a local [trace-data](https://github.com/Questie/trace-data) checkout, or a directory of packs, and writes the same Questie correction and translation modules. See [DESIGN.md](DESIGN.md) for how it is built and what has to match the TypeScript tool.

Every tool for packs, the backfill and the compactor among them, is listed with its command in [PACKS.md](PACKS.md).

[FUTURE.md](FUTURE.md) lists the improvements still open (incremental runs, cooccurrence's memory, ...), with the
numbers behind them and when each becomes worth doing.

## Requirements

- Rust 1.86 or newer (`cargo`)

## Usage

```sh
cd tools/corrections-extractor-rs
cargo run --release -- --trace-data ../../../trace-packs   # a directory that holds packs/
cargo run --release -- --trace-data ../../../trace-data    # or a trace-data JSON checkout
```

| Option | Default | |
|---|---|---|
| `--trace-data DIR` | `$TRACE_DATA_DIR` | The trace-data checkout to read, or a directory that holds `packs/` |
| `--remote REMOTE:BUCKET` | `$TRACE_REMOTE` | Read the packs from the archive bucket instead, without storing them: an rclone remote and the bucket, such as `ovhcloud-uk:intake-archive-bucket` |
| `--rclone-config FILE` | `$RCLONE_CONFIG`, or where rclone keeps it | The rclone configuration that holds the remote's key. rclone itself is not needed |
| `--output DIR` | `output`, or `output/sample-<PERCENT>` | Where the modules go |
| `--sample PERCENT` | `$EXTRACT_SAMPLE` | Only this percentage of submissions, the same ones every run (and the same ones as the TypeScript tool's sample) |
| `--threads N` | one per core | Threads that read, decode and observe. With `--remote` each downloads its own batches, so more threads than cores help when the download is what the run waits for |
| `--spill-dir DIR` | `<output>.spill`, beside the output | Where the observations of the fields with a custom merge go while the run lasts. It must be missing, empty, or left by a stopped run; it is emptied at the end, and removed if the run made it |
| `--spill-segment-mib N` | 256 | How much of one field's observations is merged at a time: memory follows it, at a few times as much |

The observations need about 50 KB of disk per submission (30 GB for 600k), plus room for one copy of the largest field while it is split into segments; each field's file is deleted once merged. Memory stays at a few GB whatever the size of the archive, except that one entity's observations are always merged together.

Every run reads every submission: there is no incremental store. Every accepted submission is in `packs/` of the London archive bucket `intake-archive-bucket`, about 425 GiB on 2026-12-05; the compactor adds about one pack an hour. A run reads them in one of two ways, both with a personal read-only key in an rclone configuration (trace-intake's [docs/dataset.md](https://github.com/Questie/trace-intake/blob/ovh-migration/docs/dataset.md#packs) has the key and the remote):

- **From the bucket, storing nothing.** The run downloads the packs' indexes, then the submissions as it observes them, and writes none of them to disk. It takes as long as the download: every run downloads everything it reads. A sample downloads only its submissions (`--sample 1` is about 1% of the bytes).

  ```sh
  target/release/corrections-extractor-rs --remote ovhcloud-uk:intake-archive-bucket --output output
  ```

  A download that fails after its retries, or a pack the compactor rewrote while the run read it, ends the run and keeps the previous output: run it again.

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
