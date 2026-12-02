//! Values as compact bytes ([`codec`]), shared by the tools that write records to disk: the
//! relations episode store and ingest's spill files.

mod codec;

pub use anyhow::{Error, Result};
pub use codec::{read_varint, write_varint, Decode, Encode, Input};
