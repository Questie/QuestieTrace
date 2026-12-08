# corrections-extractor-rs: design

The corrections extractor, in Rust. It reads every submission of the trace archive and writes
`forever{Npc,Quest,Item,Object}Traces.lua`, `xpDB-traces.lua`,
`lookup{Npcs,Quests,Items,Objects}/<locale>.lua` and `meta.json`.

It was ported from the TypeScript tool in `tools/corrections-extractor`, which is deprecated, and
writes what that tool writes at the parity point named in [PARITY.md](PARITY.md). Until the
changes made to the TypeScript tool since that point are ported, a change here that is meant to
keep the output is checked by running both on the same sample and diffing what they write
(`scripts/parity.sh`). After that, the rules change here.

## Why a port, and what changes

Measured on the TypeScript tool (2026-11):

- Decoding (print alphabet, raw inflate, CBOR into JS objects) is ~88% of the time spent on a
  submission; all observers together are ~8%.
- A 5% sample (6,760 submissions) took 19 min: ~14.5 min observing, most of it outside the
  observers (worker messaging, DuckDB batch writes), and ~4 min folding and writing.

The port keeps the observable behaviour and changes how it is computed:

| TypeScript | Rust |
|---|---|
| Decodes every session into JS objects | Decodes lazily: a function stream when first read, and then only the stream entries read (a binary search over time probes a few); event arguments when first read |
| Worker threads, results posted to the main thread | Worker threads claim submissions one at a time; one thread folds them in order, the workers at most a few submissions per thread ahead |
| Incremental DuckDB/parquet store between runs | An observation store too: one SQLite file per observer version, an entry per submission (`corrections/src/store.rs`). An entry holds every session of its submission, so it depends on nothing else, and which copy of a session a run uses is decided when the store is replayed |
| Observations as JSON values with string keys | Typed observations per field |
| Scalar observations summarized on the main thread | Pre-merged per session and value on the worker that observed them |
| Raw custom-merge observations on disk | On disk too, for the run only: one log per field, keyed by entity, merged one segment of entities at a time (`corrections/src/spilled.rs`, `crates/spill`). At about 50 KB per submission they outgrew memory |

Source: a trace-data checkout or a directory of packs (`--trace-data` or `TRACE_DATA_DIR`), or
the packs of the archive bucket (`--remote` or `TRACE_REMOTE`), read without storing them. A
worker reads a batch of the listing at a time: neighbouring frames of one pack, up to 16 MiB,
in one read, which for the bucket is one request (`trace_pack::source`). Each worker downloads
its own batch, so there is no download queue and nothing to keep in step with the fold; what a
run holds of the bucket at any time is one batch per thread.

Each worker decodes a submission into its own arena (bumpalo) and resets it once the
submission is observed: decoded values own nothing, so a submission's tree is freed at once
instead of value by value. A worker keeps at most 16 MB of arena between submissions, so one
huge submission does not stay pinned for the rest of the run. Everything else (observations,
the fold) uses mimalloc as the global allocator: with the system allocator, threads contended
on it and used twice the memory.

## Layout

```
crates/
  trace-data/    Reading submissions: listing and sampling, the JSON envelope, export markers,
                 print decoding, inflate, CBOR, the Lua-like Value tree, lazy Session view,
                 stream lookups (value_at, nearest_by_time). Knows nothing about corrections.
  corrections-observe/
                 What is observed in a submission: the observers (one module per field), their
                 value types and codecs, the probes they share, the tables they read. It does
                 not depend on corrections, so nothing there can change an observation.
  corrections/   The rest of the extraction: the fold (session order and dedupe), the merges
                 (one module per field, as the observers), finalize, Lua writers, lookups, CLI.
                 It names the modules of corrections-observe as its own.
scripts/
  parity.sh      Runs both tools on a sample and diffs their outputs.
```

## Pipeline

1. **List** the archive: `submissions/<yyyy-mm>/*.json` of a checkout, or the index of every
   pack, as keys `<yyyy-mm>/<file>.json`, each with a fingerprint of what it holds. The listing
   is kept in the store. Then apply the sample (`--sample` / `EXTRACT_SAMPLE`: first 4 bytes of
   SHA-256(key) as a fraction below the percentage) and sort newest first.
2. **Observe** what the store has no entry for, on worker threads, a batch of neighbouring
   submissions at a time. Each submission: read the envelope, decode every export, and per
   session compute its key and, for Forever sessions, the staged observations of every observer
   (scalar ones already merged per value). Every session is observed, also one a newer
   submission exports again: what is observed in a submission depends on nothing else, which is
   what lets it be kept (`corrections-observe/src/submission.rs`). The result goes into the
   store, in any order.
3. **Replay** the store: read the entries of the listed submissions newest first and **fold**
   them in that order on one thread. Of each session key only the first copy met is used (newest
   submission, then export order); sessions without a key are always used. Scalar fields go into
   per-value summaries; custom-merge fields keep every observation.
4. **Finalize** merges facts per field, builds records and writes the Lua modules, then
   `meta.json` last (it marks a complete run).

`--offline` is steps 3 and 4 over the listing the store kept. A store entry is used while its
submission is listed with the fingerprint the entry was observed from, and the store's file is
that of the observer version: a hash of `corrections-observe`, `trace-data` and `spill`, the
code that decides what is observed and how it is written, as tokens without tests and comments
(`corrections-observe/build/`). It does not see the toolchain or the dependencies from
crates.io. Reading the packs is not part of it either: what a frame reads as is compared with
the checksums the pack's index lists for it, which are its fingerprint, and a frame that reads
as something else is a submission that could not be read (`trace-pack/src/source.rs`).

## Behaviour kept from the TypeScript tool

These decide the output bytes. Each was made to match the TypeScript tool when this one was
ported, and was a difference in the output or would have been. Change one on purpose, not by
accident.

- **Value shapes.** The CBOR decoder normalizes tables the way `core/trace-data/cbor.ts`
  does: a table whose keys are exactly `1..n` is an array unless its first value is itself a
  table with only positive integer keys; nil values delete keys; boolean/table keys are
  dropped; an empty table is an empty array. `Value::is_array()` reports that shape. Code that
  ported `Array.isArray(x)` must use it.
- **Key order.** JS objects iterate integer-like keys (canonical, `0 ..= 2^32 - 2`) ascending,
  then other keys in insertion order. `Table::entries()` yields that order. Observers that
  ported `Object.keys`/`Object.entries` must use it.
- **Keys are strings in JS.** `getStream(session, name, 100)` finds key `100` and key `"100"`.
  `Table::get` accepts both.
- **Numbers.** Every CBOR number is an `f64`. Output formats numbers like JS `String(n)`
  (`ryu-js`). Integers are compared as `f64`.
- **Map and Set order.** Where TS iterates a `Map`/`Set` and the order reaches the output
  (or a stable sort's tie-break), use `IndexMap`/`IndexSet` in the same insertion order.
- **Sorting.** JS `Array.prototype.sort` is stable: use `sort_by` (stable), never
  `sort_unstable`, when ties can occur. Default JS sort without a comparator compares as
  strings.
- **Scalar summaries** keep value groups in first-met order; ties in the default order resolve
  to the earlier group (stable sort).
- **Session identity.** Session keys are compared for equality only, so a session is
  identified by its two start clocks (`-0` treated as `0`). Sessions without both clocks get
  their own identity, numbered by fold order (`#<n>` in TS).

## Known differences

Reviewed and left as they are: real trace data cannot produce any of them.

- A submission whose `export_string` holds a lone UTF-16 surrogate escape (`\ud800`) is read as
  "no export_string"; JS strings allow lone surrogates, Rust strings do not.
- An entry without `t` reads as NaN here and as NULL in the TS tool's DuckDB summary, so
  `latestT` and the time within the newest session can differ for it. The addon always records `t`.
- A sample, target change or combat event without `tp` reads as NaN here and as `undefined` in TS,
  so which NPC a subname is paired with can differ for it. The addon always records `tp` since the
  subname stream exists.
- An observer that panics stops the run even on a session copy that would be skipped as a
  duplicate; the TS tool only stops when the failing copy is used.
- A top-level `buildInfo` that is text, or whose version (`buildInfo["4"]`) is a hex, octal or
  binary string, gives no version here, so the session counts as Forever; JS reads a character
  of the text, or the number the string spells. The addon always records `buildInfo` as a table
  with a numeric version.

## Observers

One module per field under `corrections-observe/src/observers/<entity>/`, holding the field's
value type and its observer, next to their tests. An observer is a plain function
`fn(&Session) -> Vec<Observation<T>>` and must not hold state between sessions. Shared helpers
keep the names of their TS counterparts (`probes`, `correlate`, `guid`, `item_link`,
`_encounters`, ...).

A field with a custom merge has it in the module of the same name under
`corrections/src/merge/<entity>/`, next to its tests. The two crates are the line between what
is observed and what is made of it: the TypeScript tool draws it between `extract/observers/`
and `extract/merge/`, and hashes the first to know when its stored observations are stale.

Tests are ported from the `.test.ts` next to each observer, keeping their expectations. A test
that cannot be ported 1:1 says why.
