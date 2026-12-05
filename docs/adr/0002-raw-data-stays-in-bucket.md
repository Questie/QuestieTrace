# 0002: Raw submissions stay in the bucket

Status: Accepted · 2026-11-09 · superseded in part on 2026-12-04, see the note

> **Since the switch to trace.questie.dev on 2026-12-03**, accepted submissions are packed into `packs/` of the London archive bucket `intake-archive-bucket`, which holds every accepted submission, Railway's included. `trace-intake-ovh` keeps only Railway's original JSON, and nothing is added to it, until it is retired. The Rust extractors read a local copy of `packs/` ([data flow](../data-flow.md)). The TypeScript extractor and the trace-analyzer still read `trace-intake-ovh` as described below, and need a pack source before it is retired.

## Context
The local rclone mirror of the bucket reached 141 GB, and the disk ran low. Exports are cumulative, but deduplicating sessions would still leave about 60–95 GB. OVH charges nothing for downloads or API requests.

## Decision
The OVH bucket `trace-intake-ovh` is the only copy of raw submissions, and the extractor's default source. The extractor lists it with rclone (remote `ovhcloud-de`, the same name for the whole team) and downloads only new submissions, in batches into a temporary directory that is removed after each batch. No raw submissions or sessions are kept locally; only their observations are, in `trace-session-store` ([0001](0001-observations-store-in-parquet.md)).

## Consequences
- Local disk use is the observation store (a few GB) plus outputs.
- A full re-run downloads everything again: free, but slower than reading a local copy.
- Submissions deleted from the bucket (rejections) are dropped from the store. Older submissions holding unobserved copies of their sessions are observed again.
- The trace-analyzer reads the bucket too, downloading a submission when it is opened. A local mirror is no longer needed.
