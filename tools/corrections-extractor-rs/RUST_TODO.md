# Rust extractors: what is strange or needs fixing

Found while porting the corrections extractor to parity with TypeScript master `bb3a238`
(December 5, 2026), in the reviews of that port, while validating the relations tie floor, and
while building the observation store and the bucket reader (December 7).
Each item says where it is, why it matters and what to do. Items marked **both tools** change what
both write: until the last changes made to the TypeScript tool are ported ([PARITY.md](PARITY.md)),
change them in TypeScript and Rust together, or the comparison of the two breaks.

## Do in both tools

### Contributor counts per character no longer reach the output

- **Where:** `corrections/src/merge/quest/characters.rs` (`CharacterTally`, a set of contributors per
  (race, class) per quest), read by `merge_all_character_requirements` in `finalize.rs`. TypeScript:
  `CONTRIBUTOR_FIELDS` in `extract/aggregate.ts`.
- **Why:** since 6036f30 (TS 458fa4a), requiredRaces and requiredClasses are a whitelist of what was
  seen. The merge only checks `count == 0`, which cannot happen, so counting sessions instead of
  contributors gives byte-identical output. The distinct count costs memory per value.
- **Fix:** keep an ordered set of (race, class) per quest instead. Drop the test
  `tallies_the_distinct_contributors_of_each_character` with it: it checks logic that no longer
  reaches the output. The contributors of `Sessions` stay: objectives and triggerEnd still use them.

### Which progress text an objective gets depends on observation order

- **Where:** `merge` in `corrections/src/merge/quest/objectives.rs` (`progress_slots`) and TS
  `mergeQuestObjectives` (`progressSlots.set`).
- **Why:** an objective index takes the text of the last progress match read, across all sessions.
  That text decides the icon, the completions it must explain and which NPCs are kept. To match TS,
  `per_session` (in `corrections-observe`) repeats an index's last progress slot at the end when the
  text came back within a session (A, B, A must read A; 519b305). That workaround exists only to copy "last read wins".
- **Fix:** decide the text deliberately, for example the one seen in the most sessions. `per_session`
  could then drop the repeat. That changes what is observed: the store gets another version.

### What ignoring an NPC or object does besides leaving it out

Found when the ignored NPC 6110000 and object 7983211 were ported (December 8). Both tools do the
same; each may not be what is wanted:

- A kill credit based on the ignored NPC is dropped from the quest's objectives, yet its entry stays
  in `killCredit-review.json` when the quest's other objectives are still exported.
- Ignoring comes after the objectives are merged. When the ignored NPC wins an objective, that
  objective is dropped and does not go to the runner-up, which usually costs the quest all its
  objectives.
- When the ignored NPC is a quest's single finisher as seen, the quest's turn-in points go to it and
  are discarded. The finisher that is exported gets none.

## TypeScript bugs the review found (Rust already handles them)

- **A NaN reputation standing.** Traces are CBOR, which holds NaN and infinities. TS skips the
  faction in memory, but its on-disk store writes the reward as `[faction, null]` (JSON.stringify).
  Infinite gains also become `null`. Rust crashed on this until ebedbec; it now reads a non-finite
  standing as missing. TS should do the same where it reads `currentStanding` and `barValue`.
- **`readMergeCsv` matches locales by suffix** (`extract/merge/resources/csv.ts`): a crafted locale
  such as `"71139.enUS"` finds the enUS ItemSparse file. Rust matches the locale list exactly. Only
  fake locales are affected. Match the exact `<table>.<locale>.csv` name.
- **Six tests that pass with the rule they cover removed.** The Rust copies were fixed in ea028cf
  (see that commit for each case); the TS originals still have the gaps:
  - the enUS window across samples in another locale;
  - a done word must be last or followed by a preposition;
  - progress matches skip texts with a redacted player name (no test at all);
  - credited monster objectives skip redacted and optional texts;
  - items missing from the CSVs (the fixture puts enUS names in the lookups, which production
    never does);
  - 40 yards per map unit for unknown zones (the test accepted about 16 to 80).

## Rust

- **No sweep for NaN in other numeric fields.** The reviews found only the reputation standing.
  CBOR can carry NaN or infinity in any number, and a merge that relies on `==` or `expect` can
  panic on one. Worth one pass over the merges, validating numbers where they are read.
- **Spawn clustering rules have no unit test that catches them.** Removing the requeue after
  refinement (772df0b), flipping the heap tie-break or setting `CELLS_PER_RADIUS` back to 10 leaves
  every test in `merge/npc/spawns.rs` green. Only the 1% parity run catches them (32, 698 and 614
  differing lines). TS has the same gap. A small hand-built layout per rule would do.
- **One rule, two guards:** objectives without any matched objective are filtered in `finalize.rs`
  (`matched_objective_count(value) > 0`) and again by the Lua writer (`render_objectives` returns
  None). The finalize filter is not observable on its own.
- **`FALLBACK_YARDS_PER_UNIT` (40) is defined twice:** `merge/npc/spawns.rs` and
  `merge/quest/trigger_end.rs`. TS duplicates it the same way. One constant would do.
- **Redundant test:** `merge_sorts_rewards_by_faction_id` in `merge/quest/reputation_reward.rs` passes without the
  sort (68 is first and the only gain). Other tests catch every change to the sort, so it is harmless.
  It mirrors a TS test.
- **Pack ingest is slow for relations:** `relations ingest` from `/mnt/wsl/data/trace-packs` took
  63 minutes for 667,424 submissions (peak 2.8 GB). Every signal plus combine took about 18 minutes.
  Not profiled. Keeping what ingest distils per submission would cut it to what is new: see
  [FUTURE.md](FUTURE.md#incremental-relations-runs).

## The observation store and reading from the bucket

Left open by the incremental runs of the corrections extractor (December 2026):
it reads the packs straight from the archive bucket (`--remote`), keeps what it observed in each submission
(`--store`), and makes its output again without the archive (`--offline`).

- **Only the corrections extractor has any of it.** `relations`, `farm-spots` and `trace-pack unpack` take a
  directory and keep nothing. Relations' ingest is the same shape as observing, 63 of its 81 minutes; what it
  would take is in [FUTURE.md](FUTURE.md#incremental-relations-runs). Its ingest reads submissions one at a time
  on rayon and turns a panic into one failed submission: to read the bucket it has to read in batches
  (`source::fetch`) and end the run on a failed download.
- **The observer version does not see the toolchain or the dependencies from crates.io.** It hashes the code of
  `corrections-observe`, `trace-data` and `spill`. A new compiler or a new version of a dependency that changes
  what is decoded or observed needs the store emptied by hand: delete `observations-*.sqlite3` in the store
  directory. Hashing `Cargo.lock` would start a new store at every dependency update, nearly always for nothing.
- **Some of what is hashed is not used to observe.** `trace-data`'s `source.rs` (listing and sampling) and
  `export_string_span` are part of the observer version: editing them starts another store for nothing. The hash
  takes whole crates, which is what keeps it simple.
- **A store keeps the file of the version used last, and any other for 14 days after its last run**
  (`KEPT_UNUSED` in `store.rs`), about 13 GB each for the whole archive. A run says how many there are and how
  much they take. There is no option for either; delete the files to have the space back sooner. Trying two
  changes to an observer for more than two weeks still costs the store of the version before them.
- **The lock file of a removed store file stays,** empty but for a line that says when it was last used.
  Removing it would let a run that had just opened it hold a lock no other run sees.
- **Nothing ties the tables of a store file to `LAYOUT`.** A change to the tables or to how an entry is packed
  needs the number raised by hand. A file made before such a change fails with an SQLite error, not quietly.
- **A submission that cannot be read is read again by every run with the archive.** The reader (`trace-pack`)
  is not part of the observer version, and a pack on disk can be whole again under the same fingerprints, so
  what could not be read is not kept as final. On the archive of December 7 that is 153 of 667,424
  submissions, each a download of its own from the bucket. All 153 are exports that do not decode (payloads cut
  short, CBOR the decoder refuses), which is settled once a frame was read and matched its index: such a
  submission could be kept as final, and only what the reader failed on read again. `Fetched::submission` knows
  which of the two it was.
- **The observer version knows macros by their names, and reads tokens.** `include_str`, `include_bytes` and
  `option_env` named without being called are a build error, which covers another name for one and a macro that
  is handed one. `include!` and `env!` under another name, or handed to a macro by name, and a macro of another
  crate that compiles a file in, are not seen. Nor is how code is written where a macro can tell: `line!`,
  `column!`, `stringify!` of more than a word, a derive that reads doc comments. Nor the manifests: the edition
  and the features of dependencies. None of these is in the three hashed crates today.
- **A run that is killed while it keeps a pack's index leaves a file beside it** (`<hash>.packindex-<pid>-…`
  in `pack-indexes/`), which nothing removes. They are small.
- **The kept pack indexes are those of the bucket listed last.** `pack-indexes/` holds one bucket's indexes: a
  run that lists another bucket with the same store removes them, and the next run of the first bucket reads
  them again (about 40 s for 2,000 packs).
- **Some code on the observing side is only used by merges.** Editing it gives the store another version for
  nothing: `js::{hypot, min, to_fixed_4}`, `SpawnToken::priority`, `CreatureIcon::Interact` and
  `CreatureIcon::name`, `Faction::letter`, `SessionScalars::{is_empty, by_locale}`, `FactionRecord::capacity`,
  and probes no observer calls (`QuestSet`, `completed_quests_at`, `quest_id_at`, `unit_guid_at`,
  `player_zone_near`, `player_pos_near`). The compiler lists them when everything in `corrections-observe` but
  `observe_session` is made private. Move a helper to `corrections` when it is next changed; delete the probes
  if nothing is going to call them.
- **Entries that nothing lists any more are never removed.** A listing removes no entry, so that reading another
  archive for once costs nothing. The entries of submissions that were removed from the archive stay; they are
  few. There is no command to tidy the store: delete its file to start anew.
- **The replay folds on one thread.** Reading the store is spread over the threads; the fold is not, and it is
  most of a run that finds nothing new. Fields do not depend on each other in the fold, so they could be folded
  side by side.
- **Nothing shows the observations behind one value.** The TypeScript store could be queried with SQL
  (`views.sql`). Here an entry is bytes only this tool reads. A command that prints what was observed for one
  quest or NPC, per submission and session, would answer "why did it export this"; the replay has all it needs.
- **The store is not shared.** Each machine observes for itself. Entries depend on the submission and the
  observer version alone, so the store of one machine is as good on another: a run on the server could publish
  its store beside the packs, and a run elsewhere could start from it, when it runs the same observer version.
- **A file of a checkout is told by its size and the time it was written,** not by what it holds: a file
  written again with the same size and time is not observed again. Packs are told by the checksums in their
  index, and what a frame reads as is compared with them.
- **The compactor's S3 client looks the provider's address up for every request.** ureq resolves the host before
  every request, also one that reuses a kept connection. `trace-pack`'s reader keeps the address (`KeptAddress`
  in `src/remote.rs`); the compactor's client (`trace-compactor/src/s3.rs`) does not. Its comment on
  `CONNECTIONS_KEPT` assumes only new connections look the address up.
- **Two S3 clients read the same bucket:** the compactor's, which also writes, and `trace-pack`'s, which cannot.
  The read side (signing, retries, timeouts, listing) is duplicated on purpose, so that the compactor was not
  touched. Let the compactor read through `trace_pack::remote` when it is next changed.
- **A full run from the bucket has not been timed.** Measured from the bucket: a 0.2% sample (89 s from an empty
  store, 6 s after) and 64 batches of 16 MiB (about 30 to 36 MB/s on a 500 Mbit/s line, with the JSON rebuilt).
  There is no option to limit the download speed.
- **`loose/` is not read:** the traces of about the last 48 hours, before the compactor packs them. They are
  JSON, four times the size of their packs. Decided December 5: packs only.
- **Reading in batches costs a batch of memory per thread:** up to 16 MiB of frames each. One day of local packs
  on 28 threads: 13% faster (139 s against 159 s), peak 8.0 GB where it was 7.5 GB.
- **A local pack that cannot be read loses a batch, not a frame.** A read error on disk marks every submission
  of the batch unreadable (up to 16 MiB of frames) where it marked one. They are reported as skipped either way,
  and read again by the next run.
- **Memory while observing grows with the threads.** Each worker keeps a batch and the largest submission it
  decoded. The whole archive took 8.8 to 9.0 GB on 28 threads and 5.1 GB on 16; `--threads` lowers it. A run
  that only replays takes 2.7 GB.
- **What the whole archive through the store was compared with.** The TypeScript tool's output of
  December 5 (QuestieDB #316, 42 files): byte for byte the same, from a store that a run filled while
  it was killed twice and went on each time, replayed under the rules of `7f427da`. And itself: the run
  that went on, a run without the archive and a run with it again write the same 44 files. Not compared
  on the whole archive: `killCredit-review.json` and `meta.json`, which QuestieDB does not hold, and
  the run of the binary before the store (commit `bac7c11`), which was stopped at 86,000 of 667,424
  submissions on December 7 when the machine was short of memory.
- **A first run of the whole archive was not timed from start to end,** for the same reason. The two thirds
  observed before the second kill took 69 minutes on 28 threads.
- **A panic while observing has no test.** The run names the submission and ends (`BatchFailure::Observing` in
  `run.rs`), but no test can make an observer panic.

## Relations

- **The tie floor was measured and left out.** `min_handoff_share` at 5%, which is not committed,
  removed the 6 ties it targets on the archive of December 5. It changed nothing useful in the output: the four
  quests around 92550 and 93927 have nothing written either way, and only lose a misleading
  "undecided" label. Retraining the model on the changed cooccurrence candidates cost 5 relations
  that agree with authored data (97917: 3 OR members; 93444: 2). Combined true positives went from
  1,120 to 1,117; precision stayed 98.5%. A rerun without the floor was identical, so the floor caused
  all of it. If the labels matter, apply the floor to the review's undecided list only, so the
  model's training data stays the same.
- **Relations near the minimum score flip on any recalibration.** Changing cooccurrence candidates
  shifts every model weight a little. Relations with medium confidence right at `minScore` 0.9 then
  fall out, and AND lists kept together by one member go with it (93444). Expect such noise in every
  change to the signals. Judge changes by the authored agreement and precision on the whole archive,
  not by single quests.
