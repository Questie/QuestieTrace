# Future improvements

What the memory work of December 2026 (branch `perf/bounded-memory`) pointed to but did not do, and what the plan
the Rust tools were built by left open when the Rust extractor became the primary one. Each item says what it
fixes, measured where we have numbers, what it would cost, and when it becomes worth doing.

The numbers are from the archive of December 1, 2026: 606k submissions, 3.1M episodes, 193k characters. The
archive grows by about 22k submissions a day (about 59 GiB of JSON, 15 GiB of packs), so anything that grows with
it will come back.

## Incremental relations runs

**What it fixes.** Every relations run decodes every submission: ingest took 63 of the pipeline's 81 minutes on
December 5, 2026. Decoding is nearly all of it, and it grows with the archive, run after run.

**The idea.** What the corrections extractor does since December 2026 (`crates/corrections/src/store.rs`): keep, per
submission, what was got out of it, and decode only the submissions that are new. Ingest's first step is the same
shape: every submission is decoded and its sessions distilled, and only the distilled values leave the worker. Keep
those per submission, under the submission's name and fingerprint and a version of the distilling code.

**What makes it easy now.**
- A stored value must depend on its submission alone. Ingest's distilled sessions do: copies of a session across
  submissions are merged afterwards.
- The store, the fingerprints (`trace_pack::source`) and the way to hash a crate into a version
  (`corrections-observe/build/observer_version.rs`) exist. The store takes bytes; the distilled values have a codec
  (`crates/spill`).
- Reading in batches (`trace_pack::source::fetch`) then lets relations read the bucket too.

**When.** When the relations pipeline is next worked on.

## cooccurrence holds every character's history

**What it fixes.** cooccurrence is relations' peak now: 8.6 GiB. It keeps every character's completion history at
once (about 45 KB per character): 117M stamps in 3.7 GB, a held-together bit matrix of 1.4 GB, dense indexes of
1.9 GB. It grows with the number of characters.

**The ideas, cheapest first.**
1. The dense indexes (`Population::takers`, `completers`, `Character::done`) as `u32` instead of `usize`: about
   0.9 GB. Mechanical, but 86 call sites.
2. Stream the inference. Its passes count things per pair of quests across characters, so they could run one
   character at a time against counters per quest pair: memory bounded by quests, not characters. A redesign of
   `prerequisites`, `coflag` and `exclusion`, checked against today's output on the full archive.

`PackedStamp` (history stamps from 48 to 32 bytes) bought time, not a bound: drop it in the redesign.

**When.** 1 when cooccurrence passes about 12 GiB (around 850k submissions at today's slope). 2 well before 31 GiB
is in sight (around 2 million).

## Rules that only comments hold up

Two of the memory fixes are exact only because of how their data is read today. A later change to the reader
would change the output without a test noticing.
- **handoff's evidence** (`signals/handoff/tally.rs`): a pair keeps the first five examples of each priority and the
  first two counter-examples, because `pick_evidence` sorts by priority and shows at most five. Make it one type
  that both keeps and picks, so the rule lives in one place.
- **offer-set's blocked lists** (`signals/offer_set/aggregate.rs`): each distinct list is kept once, because
  `all_of_confirmed` only asks whether some list holds one quest and not another. Make it a type whose only
  question is that one (`separates(a, b)`), instead of a `Vec<Vec<QuestId>>`.

**Cost.** Small, no output change. **When.** Next time either file is touched.

## The extractor's spill

- **Codec upkeep.** Every new observation value type needs an encoding in `corrections-observe/src/codec.rs`. Structs are one checked
  line (`codec_struct!`); the enums that carry data (`StartedByStarter`, `FinishedByFinisher`) are written by hand.
  A `codec_tagged!` macro would make those one line too.
- **Disk.** About 50 KB per submission while a run lasts (12.3 GB at 606k), plus a copy of the largest field while
  it is split. It grows with the archive; incremental runs would keep it, not rebuild it.
- **Big fields that summarize.** `questFactions` (a set of at most two factions per quest) and `requiredLevel` (a
  minimum) write every observation only to reduce them to almost nothing. Summarizing them while folding saves
  disk and time. Worth it only if the spill's I/O shows up in run time.
- **One entity is never split.** A merge holds all of one entity's observations: a very busy NPC's spawns must fit in
  memory. Not a problem yet; if it becomes one, cluster spawns as they come.

## The layer that imitates JavaScript

**What it fixes.** `crates/corrections` was ported to write byte for byte what the TypeScript tool writes, down to
error texts, so it carries a layer that imitates JavaScript. Since the Rust extractor is the primary one
([ADR 0007](../../docs/adr/0007-rust-extractor-is-primary.md)), an output may differ from the TypeScript tool's where
the difference is understood, and the layer can go. Counted in November 2026:
- `js.rs` (196 lines, in `corrections-observe`): `js::number` (JS `Number()` on strings, 16 call sites), `js::trim`
  and `js::is_whitespace` (11), `js::round` (`Math.round`, 6), `js::to_fixed_4` (spawn dedupe keys, 2), V8's `hypot`
  (1), and `min`, `max`, `sign`, `string`, `format_number`, `is_integer`;
- the `Js` value model the Lua writer builds its output from (`lua.rs`, 74 uses);
- error texts in `trace-data`: zlib's through the C zlib (`flate2`), the only reason that dependency exists, and the
  UTF-16 quoting of bad characters in print decoding.

**The idea**, one item per commit, most valuable first:
- Replace the `Js` model in `lua.rs` with typed records written straight to Lua.
- `js::number` becomes explicit parsing of what the data holds (digits, a sign, a decimal point), with the cases
  that differ handled on purpose.
- `js::round` becomes `f64::round`: identical for positive values, and coordinates are positive.
- `js::to_fixed_4` spawn keys become integer keys (coordinates in ten-thousandths).
- V8's `hypot` becomes `f64::hypot`. It may move a last bit; the comparison shows whether any decision flips.
- Error texts in plain Rust words; drop `flate2` and the UTF-16 error path from `trace-data`.
- `js::trim`: one JS-whitespace helper shared with relations (`crate::text` today) only where names are compared,
  plain `trim` elsewhere.
- Helpers that `corrections` and `relations` both have get one home only when they are the same responsibility:
  number text for the outputs, the race and class masks.

**Not part of it.** `trace-data`'s table-shape rules (when a Lua table is an array, key order) are how the data is
read by both pipelines, and relations' parity rests on them. The arena, lazy decoding and the other speed work stay
as they are ([HISTORY.md](HISTORY.md)).

**What it costs.** Each item is checked against the output before it: the same values, or a difference that is
understood and counted in the commit message. `scripts/parity.sh` compares bytes; it would first have to compare
values (Lua modules line by line with timestamps masked, JSON by value, `meta.json`'s skipped and partial files by
name and count, not by reason text). An item in `corrections` is checked on the whole archive with `--offline`. One
in `corrections-observe` or `trace-data` gives the store another version, so the whole archive is read again.

**When.** It was the next step of the plan the Rust tools were built by, and byte parity kept it out until now. It
has no date: nothing in it changes what the output means.

## Audits of what was observed

**What it fixes.** The TypeScript tool keeps every observation in Parquet and writes `views.sql`, so "which sessions
saw this spawn, and through which unit token" is one DuckDB query
([docs/data-flow.md](../../docs/data-flow.md#querying-observations), ADR 0005). The Rust store holds bytes only the
tool reads, and the unit token of each `startedBy` and `finishedBy` observation (TypeScript `62cad93`) is not
observed at all.

**The idea.** One of:
- write the observations a run made as JSON lines, which DuckDB reads directly (`read_json`), one file per run and
  no new dependency, and port the useful `views.sql` queries;
- write Parquet as the TypeScript store does (the `arrow` and `parquet` crates are large);
- no audit output.

The first was the recommendation when this was last discussed (November 2026). Observing the unit token changes
what is observed: the store gets another version.

**When.** Before the habit of auditing is lost: the first time a wrong value in the output has to be traced back to
its sessions. [RUST_TODO.md](RUST_TODO.md) has the smaller version of it, a command that prints what was observed
for one quest or NPC.

## One home for the extraction rules

**What it fixes.** Two more copies of the rules are alive: the deprecated TypeScript extractor in
`tools/corrections-extractor`, and an older copy of it in the Exporters repository, whose dump also spawns the
TypeScript relations pipeline.

**The idea.**
- Exporters: point its dump at the Rust binaries, which read the same environment variables, or move the Rust tools
  there.
- `tools/corrections-extractor`: delete it once the first release was built from the Rust output. The DB2 exports
  the Rust tool compiles in (`src/extract/resources/`, `src/extract/merge/resources/`) have to move first, and
  `scripts/parity.sh` goes with it.

**When.** Exporters early: its copy drifts further with every rule that changes here.

## Smaller things

- Relations' ingest spreads session copies over a fixed 64 partitions, and contributors over their id's first two
  bytes: each partition grows with the archive. Flat at 2.3 GiB today; size the copy partitions from the input when
  ingest starts to grow.
- handoff and offer-set still grow with characters (1.8 and 3.4 GiB), much more slowly than before.
- The spill's segment size is bytes for relations (`RELATIONS_SPILL_SEGMENT_BYTES`) and MiB for the extractor
  (`--spill-segment-mib`): one unit would be simpler.
- `SignalInput::scratch` is used by absence only.
- `KeyedLog` gives keys back in the order first appended, so a merge sees exactly what grouping in memory gave. No
  consumer may need that today; it costs one varint per record and a sort.

## How we found things (worth repeating)

- **Measure before changing anything.** `scripts/measure-memory.sh` puts each peak next to the step that ran. Within
  a step, a throwaway probe that prints each structure's size (a detached worktree, never committed) showed what
  held the memory, and it was never where we first guessed: ingest was flat, handoff's memory was evidence, not its
  character sets, and offer-set's view lists belonged mostly to the variant targets.
- **Test at the real size.** Our "full archive" numbers came from a 200k checkout while the bucket held 606k; the
  extractor's 11 GB had been measured at 135k. Growth was 3x in data and up to 6x in memory (absence's blocked
  moments).
- **Ask what the consumer actually needs.** At most five examples shown, so keep five; "is there any list", so keep
  each list once; a count over a level known only at the end, so count by level.
- **A fast loop for a slow pipeline.** `relations signal:<name>` against an existing episode store re-runs one signal
  on the full archive in 2 to 10 minutes, and `examples/compare` checks its files by value against the previous run.
- **Make sure a test can fail.** Break the code on purpose and see the test catch it. Restore with `cp` and `touch`,
  not `mv`: a file put back with its older timestamp lets cargo keep the broken build, and the next run looks like a
  flaky test.
