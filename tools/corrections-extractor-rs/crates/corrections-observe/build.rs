//! Sets OBSERVER_VERSION, the hash of the code that decides what is observed in a submission:
//! this crate, and trace-data, which decodes what the observers read. See
//! `build/observer_version.rs` for what is hashed and what is not.

#[path = "build/observer_version.rs"]
mod observer_version;

use observer_version::{observer_version, Includes};
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let libs = [manifest.join("src/lib.rs"), manifest.join("../trace-data/src/lib.rs")];
    // `resource!` of src/resources.rs: the DB2 tables the TypeScript tool ships.
    let tables = manifest.join("../../../corrections-extractor/src/extract");
    let hashed = observer_version(&libs, &Includes(&[("resource", tables)])).unwrap_or_else(|message| panic!("{message}"));

    println!("cargo:rustc-env=OBSERVER_VERSION={}", hashed.version);
    // The directories, for a file that is added; each file, for one outside them.
    for lib in &libs {
        println!("cargo:rerun-if-changed={}", lib.parent().expect("lib.rs is in src").display());
    }
    println!("cargo:rerun-if-changed=build");
    for file in hashed.files {
        println!("cargo:rerun-if-changed={}", file.display());
    }
}
