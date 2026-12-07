//! The rules of the observer version (`build/observer_version.rs`), on small crates written to
//! a temporary directory.

#[path = "../build/observer_version.rs"]
mod observer_version;

use observer_version::{observer_version, Includes};
use std::path::{Path, PathBuf};

/// A crate in a directory of its own, removed when the test ends.
struct Crate(PathBuf);

impl Crate {
    fn new(test: &str, files: &[(&str, &str)]) -> Crate {
        let directory = std::env::temp_dir().join(format!("observer-version-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let made = Crate(directory);
        for (path, text) in files {
            made.write(path, text);
        }
        made
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Its version, with `resource!` reading files under `tables/`.
    fn version(&self) -> Result<String, String> {
        let includes = [("resource", self.0.join("tables"))];
        observer_version(&[self.0.join("src/lib.rs")], &Includes(&includes)).map(|hashed| hashed.version)
    }
}

impl Drop for Crate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LIB: &str = "pub mod quest;\npub fn limit() -> u32 { 5 }\n";
/// `inline` is a module written inside quest.rs that declares a module of its own.
const QUEST: &str = "pub mod names;\npub fn level(seen: u32) -> u32 { seen + 1 }\npub mod inline { pub fn share() -> f64 { 0.5 } pub mod deep; }\n";
const NAMES: &str = "pub fn trim(name: &str) -> &str { name.trim() }\n";
const DEEP: &str = "pub fn radius() -> f64 { 20.0 }\n";

fn small_crate(test: &str) -> Crate {
    let files = [
        ("src/lib.rs", LIB),
        ("src/quest.rs", QUEST),
        ("src/quest/names.rs", NAMES),
        ("src/quest/inline/deep.rs", DEEP),
    ];
    Crate::new(test, &files)
}

#[test]
fn comments_tests_and_formatting_are_not_part_of_the_version() {
    let made = small_crate("unchanged");
    let version = made.version().unwrap();
    assert_eq!(version.len(), 16);

    made.write(
        "src/lib.rs",
        "//! About the crate.\n\npub mod quest;\n\n/// How many.\n// As counted.\npub fn limit() -> u32 {\n    5 // five\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn limits() { assert_eq!(super::limit(), 5); }\n}\n\n\
         #[cfg(test)]\nfn only_for_tests() -> u32 { 7 }\n\n\
         #[cfg(any(test, feature = \"test-support\"))]\npub mod test_support;\n",
    );
    // A module only tests compile is not read: its file may be anything.
    made.write("src/test_support.rs", "this is no Rust at all");
    made.write("src/quest/names.rs", "pub fn trim( name : &str ) -> &str\n{\n    name . trim( )\n}\n");
    // Tests inside a module written in another file.
    made.write(
        "src/quest.rs",
        &QUEST.replace("pub mod deep; }", "pub mod deep; #[cfg(test)] mod tests { #[test] fn shares() {} } }"),
    );

    assert_eq!(made.version().unwrap(), version);
}

#[test]
fn code_is_part_of_the_version_wherever_it_is() {
    let version = small_crate("code").version().unwrap();
    let changes = [
        ("src/lib.rs", LIB.replace("5", "6")),
        ("src/quest.rs", QUEST.replace("seen + 1", "seen + 2")),
        // A module written inside another file.
        ("src/quest.rs", QUEST.replace("0.5", "0.25")),
        ("src/quest/names.rs", NAMES.replace("trim()", "trim_start()")),
        // The file of a module that a module written inside another file declares.
        ("src/quest/inline/deep.rs", DEEP.replace("20.0", "30.0")),
        // Code that is compiled under a condition other than tests is code.
        ("src/lib.rs", format!("{LIB}#[cfg(unix)]\npub fn extra() {{}}\n")),
    ];
    let mut versions = vec![version];
    for (path, text) in &changes {
        let made = small_crate("code");
        made.write(path, text);
        versions.push(made.version().unwrap());
    }
    let distinct: std::collections::HashSet<&String> = versions.iter().collect();
    assert_eq!(distinct.len(), versions.len(), "{versions:?}");
}

#[test]
fn a_file_the_code_compiles_in_is_part_of_the_version() {
    let made = small_crate("tables");
    let with_tables = format!(
        "{LIB}macro_rules! resource {{ ($file:literal) => {{ include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tables/\", $file)) }}; }}\n\
         const ZONES: &str = resource!(\"zones.csv\");\nconst NAMES: &str = include_str!(\"names.txt\");\n"
    );
    made.write("src/lib.rs", &with_tables);
    made.write("tables/zones.csv", "1,Elwynn\n");
    made.write("src/names.txt", "Hogger\n");
    let version = made.version().unwrap();

    // Changes that keep each file's length.
    made.write("tables/zones.csv", "2,Elwynn\n");
    let other_table = made.version().unwrap();
    made.write("src/names.txt", "Hagger\n");
    let other_names = made.version().unwrap();

    assert!(version != other_table && other_table != other_names && version != other_names);
}

#[test]
fn what_cannot_be_followed_is_an_error() {
    let failing = |path: &str, text: &str| {
        let made = small_crate("errors");
        made.write(path, text);
        made.version().expect_err(text)
    };
    let said = |error: String, part: &str| assert!(error.contains(part), "{error}");

    said(failing("src/lib.rs", "#[path = \"elsewhere.rs\"]\nmod quest;\n"), "#[path]");
    said(failing("src/lib.rs", "pub mod quest;\nmod missing;\n"), "mod missing is not one file");
    said(
        failing("src/quest.rs", "const TABLE: &str = include_str!(concat!(\"a\", \".csv\"));\n"),
        "cannot read which file include_str!",
    );
    said(
        failing("src/quest.rs", "macro_rules! table { ($file:literal) => { include_str!($file) }; }\n"),
        "macro table compiles files in",
    );
    said(failing("src/quest.rs", "const TABLE: &str = include_str!(\"gone.csv\");\n"), "gone.csv");
    said(failing("src/quest.rs", "pub fn broken( {\n"), "quest.rs");
}

/// The version this build was made with is the one the rules give for this crate now.
#[test]
fn the_crate_carries_the_version_of_its_own_code() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let libs = [manifest.join("src/lib.rs"), manifest.join("../trace-data/src/lib.rs")];
    let tables = manifest.join("../../../corrections-extractor/src/extract");
    let hashed = observer_version(&libs, &Includes(&[("resource", tables)])).unwrap();

    assert_eq!(hashed.version, corrections_observe::OBSERVER_VERSION);
    // It read the observers, the decoder and the tables, and no test helper.
    let read = |name: &str| hashed.files.iter().any(|file| file.to_string_lossy().replace('\\', "/").ends_with(name));
    assert!(read("src/observers/quest/objectives.rs") && read("trace-data/src/cbor.rs") && read("resources/UiMap.1.60.1.70009.csv"));
    assert!(!read("src/test_support.rs"));
}
