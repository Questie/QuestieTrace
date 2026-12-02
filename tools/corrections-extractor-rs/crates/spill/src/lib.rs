//! Records written to disk by the tools that process more than fits in memory.
//!
//! - [`codec`]: values as compact bytes, field by field (the relations episode store and ingest's
//!   spill files use it).
//! - [`log`]: values appended under a key, read back grouped by key one bounded segment at a
//!   time, in the order the keys were first appended.
//!
//! Relations' ingest partitions as it writes, into a fixed number of files (`ingest/spill.rs`):
//! it needs its partitions in a given order. A [`log`] is one file while written, which keeps the
//! number of open files small however many logs there are, and is split when read, into as many
//! segments as its size needs.

pub mod codec;
pub mod log;

pub use anyhow::{Error, Result};
pub use codec::{read_varint, write_varint, Decode, Encode, Input};
pub use log::{KeyedLog, WrittenLog};
