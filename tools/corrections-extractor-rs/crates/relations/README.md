# relations

Infers Questie quest relationship fields for WoW Forever (`preQuestSingle`, `preQuestGroup`,
`exclusiveTo`, `nextQuestInChain`, breadcrumbs, ...) from QuestieTrace recordings. It is a Rust
version of the Exporters pipeline in `tools/corrections-extractor/src/relations` (see the README
there for the reasoning behind each signal): the same inputs, steps, files and deliverables. Its
outputs matched it by value until November 24, 2026. Since then ingest leaves out beta sessions
(RELATIONS.md, "The beta"), and the Wowhead source is gone: its claims were context for reviewers
and decided nothing.

A wrong relationship hides quests from players, and a wrong breadcrumb can make Questie
auto-abandon a quest, so precision beats recall. The output is a reviewable candidate set, never an
automatic import.

## Running it

```sh
cd tools/corrections-extractor-rs
QUESTIEDB_DIR=~/path/to/QuestieDB scripts/relations.sh            # deliverables in relations-output/output/
QUESTIEDB_DIR=~/path/to/QuestieDB scripts/relations.sh --twice    # two runs, compared (catches bit flips)
```

`scripts/relations.sh` checks every input before it starts (trace-data, a QuestieDB checkout with
master's layout and its Lua, whether its imported trace modules already hold relations, free memory),
builds and runs the pipeline. Trace-data defaults to the checkout next to QuestieTrace
(`TRACE_DATA_DIR`). On the full archive of November 23 (200k submissions, 998k episodes) a run took
14.5 minutes on 16 threads, most of it decoding submissions, and at most 4.3 GB of memory. On that of
December 1 (606k submissions, 3.1M episodes) it takes 67 minutes on 12 threads and at most 8.6 GiB
(18.7 GiB before December 3): ingest 2.3, handoff 1.8, offer-set 3.4, absence 4.2 (its blocked moments
on disk), cooccurrence 8.6. cooccurrence keeps every character's history at once, so its memory still
grows with the number of characters; `scripts/measure-memory.sh` shows each step's peak.

The binary itself takes everything from the environment:

```sh
export TRACE_DATA_DIR=...                # trace-data checkout (submissions/<yyyy-mm>/*.json), or packs (packs/)
export QUESTIEDB_DIR=...                 # QuestieDB checkout (its Lua loader builds the catalog)
export RELATIONS_TRACE_MODULES_DIR=...   # optional: a dump's own forever*Traces.lua
export RELATIONS_REQUIRE_FOREVER_VERSION=1
export RELATIONS_DIR=.relations          # working files (default .relations)
export RELATIONS_BUCKET_BYTES=1000000    # optional: smaller episode-store buckets (default 32 MB), for tests
export RELATIONS_SPILL_SEGMENT_BYTES=...  # optional: how much of a signal's spilled records it reads back at a time (default 256 MiB)
cargo run --release -p relations -- pipeline
```

The environment variables are the TypeScript pipeline's (its `SCRAPER_DIR` is ignored), so the binary
is a drop-in for the Exporters dump's `relations pipeline` step. Deliverables go to `$RELATIONS_OUTPUT_DIR` (default
`$RELATIONS_DIR/output`): `foreverQuestRelationTraces.lua`, `relations-review.md` and
`relations-meta.json`. Read the review before trusting the module.

The catalog runs QuestieDB's own Lua loader (QuestieDB's bundled Lua 5.1 on x64 Linux/Windows,
else `lua5.1` on `PATH`), exactly as the TypeScript pipeline does.

Every step is also a command of its own that reads what the previous steps wrote:

| Command | Reads | Writes (in `RELATIONS_DIR`) |
|---|---|---|
| `ingest` | trace-data | `episodes/` (the episode store), `episodes.jsonl`, `episodes.sqlite` (the episode index), `reports/ingest.json` |
| `catalog` | QuestieDB (+ trace modules) | `catalog.json`, `groundtruth.json`, `reports/catalog.json` |
| `signal:<name>` | episodes, catalog | `candidates/<name>.json`, `reports/<name>-*.json` |
| `combine` | all candidates, catalog, ground truth, episodes | `relations.json`, `reports/combine-metrics.json`, the deliverables |
| `score <signal> [--min-score N]` | one candidates file, ground truth | `reports/score-<signal>.json` and a table |

`pipeline` runs ingest, catalog, every signal (one after another, each on all cores) and combine in
one process, writing every file on the way. Combine gets exactly the candidate files the run produced;
the `combine` command reads whatever `candidates/` holds, and refuses a file that no registered signal
made, such as the `wowhead-*.json` of an older run: every file there counts as evidence. There is no
incremental cache: a full run decodes every submission, which is what keeps it simple and always
consistent.

No step holds every episode. Ingest works through spill files one partition at a time and writes the
episode store (`src/episode_store`): the episodes in a compact binary format, in buckets of whole
characters (about 32 MB each, `RELATIONS_BUCKET_BYTES`), in ingest's order. The signals and combine
read it one bucket at a time (`Episodes::for_each_bucket`), several passes where a signal needs them,
and keep only what they add up across characters. absence is the exception: its blocked moments grow
faster than the episodes, so it writes them to `$RELATIONS_DIR/signal-scratch` and reads them back one
segment of quests at a time (`RELATIONS_SPILL_SEGMENT_BYTES`). `episodes.jsonl` is the same episodes as
JSON lines, for people and the TypeScript tools.

### The episode index

`episodes.sqlite` answers trace questions in SQL: who took a quest, of which class and faction, who
reached the step before, which giver offered it. Ingest builds it from the same episodes it streams to
the store (`src/index`), so it decodes nothing of its own:

- `sessions`: one row per episode, with a dense `sid` and `character_id` in ingest's order, the
  pseudonymous `session_key` and `character_key`, the build, locale, race, class, faction, lowest and
  highest level, duration.
- `session_sources`: the submissions that held each session.
- `session_quests`: one row per session, quest, stage and giver, with the first time it was seen.
  Stages are `offered` and `activeAtGiver` (offer lists), `detail`, `accepted`, `progress`,
  `complete`, `turnedIn`, `abandoned`, `removed` (quest events), `inLog` (quest log) and
  `completedAdded` (completed-quest changes; the history at capture start is left out). The table is
  clustered by quest; `session_quests_by_session` indexes it by session.
- `stages`, `giver_kinds`: the names of the codes. `ingest_failures`: every submission ingest could
  not read. `meta`: counts, values that could not be stored, and ingest's report.

Unknown values are NULL, so a level filter reads `max_level >= 58 OR max_level IS NULL`. A row with no
giver has giver kind 0 (`none`), because the clustered key cannot hold NULL.

```sql
-- Who turned in The Challenge, by faction and class
SELECT s.faction, s.class_id, COUNT(DISTINCT s.character_id)
FROM session_quests q JOIN sessions s USING (sid)
WHERE q.quest_id = 9015 AND q.stage = (SELECT stage FROM stages WHERE name = 'turnedIn')
GROUP BY 1, 2;
```

Its memory is bounded and does not grow with the archive: quest rows are sorted through runs on disk
(at most two buffers of `RELATIONS_INDEX_SORT_BYTES`, 128 MiB by default, one filling while the other
is written) and SQLite gets about `RELATIONS_INDEX_CACHE_BYTES` (512 MiB): its page cache while rows go
in, then shared among its sort threads while the indexes are built. Both spill to `RELATIONS_DIR`
(`index-sort/` and SQLite's temporary files), never `/tmp`. A writer thread owns the file, so the
episode pass only hands rows over; filling the quest table and building the indexes happen after the
last episode, and `pipeline` lets that run while the signals do, waiting for it at the end. The file
is written as `episodes.sqlite.partial` and renamed when complete.

On the archive of December 1 (606k submissions, 3.1M episodes, run on 12 threads) the index is
9.2 GB: 3,133,599 sessions of 193,055 characters and 210,300,387 quest rows, sorted through 32 runs.
It was finished 154 s after the last episode (73 s for the quest table, 81 s for the indexes) while
the signals ran, so `pipeline` waited 0 s for it, and the run still peaked at 8.6 GiB, in
cooccurrence. Every session, source and quest and stage count matched an independent derivation from
`episodes.jsonl`.

### Replacing episodes.jsonl

`episodes.jsonl` (24 GB for the archive of December 2, 2026; about 1 GB per day of packs) is written
for people and the TypeScript tools. No step of this pipeline reads it; they read the episode store.
Its readers are the TypeScript pipeline this crate replaces, `examples/compare.rs` (the parity gate
against that pipeline) and ad-hoc analysis. The index is meant to take its place, but today it keeps
less than an episode holds:

| Episode field | In the index today |
|---|---|
| key, contributor, character, submission ids, session name and order, build, locale, race, class, faction, duration | In full (`sessions`, `session_sources`) |
| `levels` | Lowest and highest level only |
| `quest_events` | The first time of each quest, stage and giver; not every event, nor their order |
| `offers` | Which quests each giver offered or had active, first time; not each list, its source (gossip, greeting, detail), `listComplete`, `trivial`/`frequency`/`repeatable`, or unresolved titles |
| `quest_log` | The first time each quest was in the log; not when it left |
| `completed` | Quests completed during the session, first time; not the history at capture start (`initial`), removals (daily and weekly resets), or which API it came from (`source`) |
| `quest_info` | Not stored |
| Times | Whole milliseconds; the episodes keep the recorded seconds exactly |

To replace it fully:

1. **Add the missing tables**, keyed by `sid` and written by the writer thread as episodes arrive (in
   `sid` order, so they need no sort): `level_changes`, `quest_events` with a sequence number for
   order, `offers` with `offer_quests` and their unresolved titles, `quest_log_changes`,
   `completed_changes` with removals, `completed_initial`, and `quest_info`. Store times exactly
   (`REAL` seconds) in these tables. `completed_initial` is the bulk of the JSONL: every quest a
   character ever completed, again in every session. Store it compactly (sorted, delta-encoded quest
   ids per session) or once per character with its changes.
2. **Prove it lossless**: a test, and a check on a day of packs, that rebuild every episode from the
   index and compare it with what ingest wrote, field by field.
3. **Measure** the size and the episode pass. The added work must stay hidden behind the signals in
   `pipeline`, and memory must stay bounded, as now.
4. **Move the readers**: ad-hoc analysis to SQL; `examples/compare.rs` retires with the TypeScript
   pipeline.
5. **Stop writing `episodes.jsonl`**: that saves its serialization in the episode pass and 24 GB per
   dump.

## How it is built

```
trace-data --ingest--> episodes --+
QuestieDB --catalog--> catalog ---+--signals--> candidates --combine--> Lua, review, meta
```

- `model.rs` holds every contract between the steps: episodes, the catalog, the ground truth and
  candidates, with the TypeScript files' field names (each side reads the other's files).
- Each step is a module whose `run` returns a typed output that knows how to `write` itself; the
  pipeline in `main.rs` only sequences them.
- Shared helpers: `timeline.rs` (completed/in-log/level at a time, per episode), `eligibility.rs`
  (race/class/level gating), `race_masks.rs`, `score.rs` (precision/recall against the ground
  truth), `text.rs` (numbers in text as the TypeScript pipeline prints them), `io.rs`.
- `ingest` reads submissions with the `trace-data` crate on all cores (one arena per worker, reset
  after each submission) and distills each session to an episode, spilling every copy to a partition
  by session key. Each partition then merges the copies of a session and resolves legacy greeting
  titles, spilling the sessions kept to a partition by contributor; each of those, in order, is
  grouped into characters and streamed to the episode store (see `ingest/spill.rs`). Sessions
  from the beta are left out and logged (`ingest/origin.rs`).
- Copies: many Forever quests exist in several copies (faction or race versions) that the server
  marks completed together. cooccurrence finds them (co-flags) and lists them as `copies` in its
  candidates file; combine takes them as its one definition of a copy (`combine/copies.rs`). A
  written target that is a copy of the reference's target agrees with it, and copies are one
  prerequisite, never an AND list. A shared name only ever makes a prerequisite list OR: some chains
  reuse one name for every step.
- Ties: cooccurrence ranks the steps every taker of a quest completed by hand-offs, and takes the
  first as the prerequisite only on a clear lead (twice the next one's rate). Otherwise it lists the
  steps as a tie (`ties` in its candidates file): whether the quest needs all of them or any one is
  more than the recordings say. Combine writes a tie as an AND list when each member has AND
  evidence of its own (resolution rule 6c); a quest left without any prerequisite then shows its tie
  as `undecided` in the review.
- Signals never read the ground truth; combine uses it to calibrate a logistic model per relation
  kind and to measure itself. It reads the recordings once (`combine/recordings.rs`), to list those that
  contradict QuestieDB's prerequisites for a person. Wowhead's claims must not be added as evidence: Questie's own
  relations were scraped from Wowhead's Series rows, so the two agree whether they are right or not.

### Adding a signal

1. Write `src/signals/<name>/mod.rs` with a type implementing `signals::Signal`:
   `name()` (the candidates file name and the `signal:<name>` command), `describe()`, and
   `run(&SignalInput) -> Result<Findings>` (its candidates, covered quests, input count, params
   and any reports; the pipeline adds the signal name and `generatedAt` to make the candidates
   file). Keep its tunables in one `#[derive(Serialize)]` struct and write that as `params`, so
   none can go missing from the file.
   Read the episodes with `input.episodes.for_each_bucket`, one bucket of whole characters at a
   time, and keep nothing that borrows from a bucket: intern character keys (`CharacterIds`) and
   keep owned, compact tallies. Test with `PerCharacter` (a bucket per character) against
   `InMemory` (one bucket) that the findings are the same.
2. Add it to `signals::registry()`.

The pipeline then runs it with the others, writes its files, `score <name>` measures it, and
combine picks its candidates up as one more model column. Fill `covered_quest_ids` honestly
(every quest the signal could judge, with or without a candidate), or recall means nothing. Its
silence counts as evidence too: combine marks a signal silent on an edge it did not claim although
it covered every quest of it. When a signal covers two quests but could never claim an exclusive
pair or a breadcrumb between them, list the pairs it could (`covered_pairs`, with
`lists_covered_pairs`), as absence does (the pairs it ties strongly): its silence then counts only
there.

One place outside the module goes by signal name and may need a line: `combine/assumptions.rs`
(`phrase`), how the Lua module's `-- Assumption:` comment words the signal's evidence, per field.
Without an entry the comment just says `<name> signal`.

Rules every signal follows (they are why the output can be trusted): never read the ground truth;
gate negative evidence ("X was not offered" only counts when the character could have taken X:
level, race, class, not completed, not in the log, and the giver starts X); count independent
characters, not sessions; keep a few concrete evidence lines per candidate; only Forever sessions
(`signals::forever_episodes`); no player names, GUIDs, realms or guilds anywhere.

## Checking it against the TypeScript pipeline

`examples/compare.rs` compares two files by value (JSON key order ignored, numbers within 1e-9,
`generatedAt` and timestamps ignored, JSONL records matched by `key`):

```sh
cargo run --release -p relations --example compare -- ts/relations.json rust/relations.json
scripts/relations-compare.sh TS_RELATIONS_DIR RUST_RELATIONS_DIR   # every file of a run
```

A TypeScript run still has Wowhead's files (`candidates/wowhead-*.json`, `reports/wowhead-inventory.json`),
its claims in `relations.json` and the review, and `contextOnly` in the meta; those are differences by
design.

## Development

```sh
cargo test -p relations
cargo test -p relations -- --ignored   # also the catalog tests that need QUESTIEDB_DIR and Lua
cargo clippy --all-targets -- -D warnings
```
