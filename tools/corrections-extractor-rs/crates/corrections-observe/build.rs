//! Sets OBSERVER_VERSION, the hash of the code that decides what is observed in a submission
//! and how it is kept. See `build/observer_version.rs` for what is hashed and what is not.

#[path = "build/observer_version.rs"]
mod observer_version;

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let hashed = observer_version::of_the_observers(&manifest).unwrap_or_else(|message| panic!("{message}"));

    println!("cargo:rustc-env=OBSERVER_VERSION={}", hashed.version);
    // Each file, and the directory of each: a file added to one is a change too.
    println!("cargo:rerun-if-changed=build");
    let mut directories: Vec<&std::path::Path> = hashed.files.iter().filter_map(|file| file.parent()).collect();
    directories.sort();
    directories.dedup();
    for path in directories.into_iter().chain(hashed.files.iter().map(PathBuf::as_path)) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
