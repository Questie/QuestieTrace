# Future improvements

What the memory work of December 2026 (branch `perf/bounded-memory`) pointed to but did not do. Each item
says what it fixes, measured where we have numbers, what it would cost, and when it becomes worth doing.

The numbers are from the archive of December 1, 2026: 606k submissions, 3.1M episodes, 193k characters. The
archive grows by about 22k submissions a day (about 59 GiB of JSON, 15 GiB of packs), so anything that grows with
it will come back.

## Incremental runs (both tools)

**What it fixes.** Every run decodes every submission: the extractor took 83 minutes on the full archive, relations'
ingest 52 of its 67. Decoding is nearly all of it, and it grows with the archive, run after run.

**The idea.** Decode only what is new, and keep what the earlier runs got out of the rest.
- Extractor: its observations already go to one log per field, keyed by entity, in fold order
  (`src/spilled.rs`). Keep those logs per day of submissions instead of per run, and a run decodes only new days,
  then merges every day's logs. The TypeScript tool did this with its DuckDB store.
- Relations: keep ingest's session copies (or the episode store) per day, and rebuild only the characters whose
  sessions changed.

**What makes it hard.**
- A submission can export a session again; the newest copy wins (the extractor's fold skips older copies, ingest
  merges them). Stored days must let a newer copy replace an older one: the log records would need the session's
  key.
- A change to an observer, the codec or the decoding makes every stored day stale: the stores need a version, and
  a full rebuild when it changes.
- Two runs must never write the same store at once.

**When.** Once a full run takes too long to run whenever it is needed: about a doubling from today.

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
