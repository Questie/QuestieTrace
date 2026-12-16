# Data flow

How a recorded play session becomes Questie DB corrections.

```mermaid
flowchart LR
  addon[QuestieTrace addon<br>/qlt export] --> intake[trace.questie.dev<br>trace-intake]
  intake -->|accepted only,<br>packed hourly| packs[(OVH London<br>intake-archive-bucket<br>packs/)]
  packs -->|new submissions only,<br>read-only key| observe[corrections-extractor-rs<br>decode + observers]
  observe --> store[(observation-store<br>one SQLite file per<br>observer version)]
  store -->|newest copy<br>per session| merge[merge + emit]
  merge --> out[output/<br>forever*Traces.lua<br>lookups, meta.json]
  out --> questie[Questie DB]
```

| Stage | Where | Notes |
|---|---|---|
| Record | `Modules/` (addon) | Events and API results per session, exported as a string |
| Intake | `trace.questie.dev` | Puts accepted submissions in the London archive bucket, where the compactor packs them about 48 hours later; deletes rejected ones. Exports are cumulative, so one session shows up in many submissions |
| Packs | `ovhcloud-uk:intake-archive-bucket/packs/YYYY/MM/DD/HH-<md5>.pack` | Every accepted submission, Railway's included. Source of truth since 2026-12-03. Read with a personal read-only key; downloads are free |
| Railway's JSON | `ovhcloud-de:trace-intake-ovh/submissions/<yyyy-mm>/<stamp>_<id>.json` | The originals of submissions accepted before 2026-12-03, each also in a pack. Nothing is added; kept until the bucket is retired |
| Observe | `tools/corrections-extractor-rs/crates/corrections-observe/src/observers/` | One module per field. Runs per session, emits observations |
| Store | `observation-store/` (`--store`) | What was observed in every submission. A run only observes new submissions, and `--offline` reads none |
| Merge + emit | `tools/corrections-extractor-rs/crates/corrections/src/` | One fact per entity and field (`merge/`, `finalize.rs`), written as Lua modules (`lua.rs`) |
| Inspect | `tools/trace-analyzer/` | Web UI for single sessions and the extract output. Reads Railway's JSON only, until it gets a pack source |

## Running

The extraction is run with the Rust tool; its [README](../tools/corrections-extractor-rs/README.md#getting-started) has the setup of the key.

```sh
cd tools/corrections-extractor-rs
cargo build --release
target/release/corrections-extractor-rs --remote ovhcloud-uk:intake-archive-bucket   # the bucket: reads what is new
target/release/corrections-extractor-rs --trace-data ../../../trace-packs            # or a local copy of packs/
target/release/corrections-extractor-rs --offline                                    # the output again, reading no archive
```

Mirroring `packs/` is described in the [Rust extractor's README](../tools/corrections-extractor-rs/README.md#where-the-archive-is-read-from).

Changing any observer code starts another store file, and the next run observes everything again. Develop observers on a sample first (`--sample 1`, see [ADR 0004](adr/0004-develop-observers-on-a-sample.md)). A change to a merge or a writer keeps the store: `--offline` shows what it does.

The TypeScript extractor this replaced was removed in December 2026 ([ADR 0007](adr/0007-rust-extractor-is-primary.md)).

## Adding an observer

Paths are under `tools/corrections-extractor-rs/crates/`. The Rust tool's [DESIGN.md](../tools/corrections-extractor-rs/DESIGN.md#observers) has the rules behind the steps.

1. Write a test first, in the observer's module: `corrections-observe/src/observers/<entity>/<field>.rs`.
2. Add the observer, one module per field with its value type. It is a plain function over one session that returns its observations, and never merges or keeps state. Helpers for the player's state at a time live in `corrections-observe/src/probes.rs`.
3. Give the field its place in what a session stages: `StagedSession` (or `StagedLookups` for translations) in `corrections-observe/src/observe.rs` and its codec in `corrections-observe/src/codec.rs`, then `accumulator.rs`, `memory.rs` and `finalize.rs` in `corrections/src/`.
4. Merge and emit in `corrections/src/`: `finalize.rs`, and for a custom merge `merge/<entity>/<field>.rs` with its test. Nothing in `corrections` can change what is observed, so changes here keep the store.
5. Check on the sample: `--sample 1`, output in `output/sample-1/`.
6. Run on all data once it's done. The changed observer code starts another store file by itself.

## Decisions

See [adr/](adr/).
