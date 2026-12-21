# 0007: The Rust extractor is the primary extractor

Status: Accepted · 2026-12-08 · the TypeScript tool was removed since, see the note

> **Since then** the TypeScript tool is no longer in the repository. The DB2 exports it held are in the Rust crates, and the trace analyzer has the decoder and the bucket source it used from it. The tool's last state is commit `7f427da`.

## Context
The TypeScript extractor no longer fits the archive. On a 1% sample (6,697 submissions) it takes 11 minutes and 17.7 GB; the archive holds more than 667,000 submissions and grows by about 15 GB a day. Since 2026-12-03 the archive is kept in packs in the London bucket, which the TypeScript tool cannot read, and a local copy of it takes 425 GiB.

`tools/corrections-extractor-rs` was ported from the TypeScript tool and writes the same files, byte for byte: on the 1% sample, and on the whole archive against the TypeScript output of 2026-12-05 (QuestieDB #316). It takes 52 s and 5.7 GB on the sample.

## Decision
The extraction is run with the Rust tool, and new rules go into it. The TypeScript tool is deprecated and stays as it is at `7f427da`.

The Rust tool has its own observation store, which replaces the store of [0001](0001-observations-store-in-parquet.md) and the versioning of [0003](0003-observer-version-invalidates-store.md):
- One SQLite file per observer version holds what was observed in each submission. A submission is known by a fingerprint from its pack's index.
- The observer version is a hash of the crates that observe, decode and encode, made when the tool is built. Another version gets another file; the file of the version used before is kept.
- Merges cannot change an observation: observers are in a crate that does not depend on them ([0006](0006-merges-outside-observer-version.md), now held by the compiler).
- The tool reads the packs straight from the bucket and stores none of them ([0002](0002-raw-data-stays-in-bucket.md)).

## Consequences
- A run that finds nothing new takes about 6 minutes on the whole archive, and `--offline`, after a change to a merge or a writer, about 5. The store takes 14 GB.
- A change to an observer still means reading the whole archive again; develop on a sample ([0004](0004-develop-observers-on-a-sample.md)).
- The Rust store holds bytes only the tool reads, so the observations are queried in DuckDB from the Parquet files that `--parquet` writes ([OUTPUT.md](../../tools/corrections-extractor-rs/OUTPUT.md#parquet)), which lack the unit token of [0005](0005-observation-token-column.md).
- The Rust tool initially depended on the TypeScript directory for DB2 exports. Moving those files into the Rust crates allowed us to remove the directory and retire the comparison script.
