//! The rules of the observer version (`build/observer_version.rs`), on small crates written to
//! a temporary directory.

#[path = "../build/observer_version.rs"]
mod observer_version;

use observer_version::{observer_version, OBSERVER_CRATES};
use std::collections::{BTreeSet, HashSet};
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

    fn version(&self) -> Result<String, String> {
        observer_version(&[self.0.join("src/lib.rs")]).map(|hashed| hashed.version)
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
const DEEP: &str = "pub fn radius() -> f64 { 20.0 }\npub struct Circle;\nimpl Circle {}\n";

fn small_crate(test: &str) -> Crate {
    let files = [
        ("src/lib.rs", LIB),
        ("src/quest.rs", QUEST),
        ("src/quest/names.rs", NAMES),
        ("src/quest/inline/deep.rs", DEEP),
    ];
    Crate::new(test, &files)
}

/// The version of the small crate with `code` as its `quest::names`.
fn version_with_names(code: &str) -> String {
    let made = small_crate("names");
    made.write("src/quest/names.rs", code);
    made.version().expect(code)
}

fn all_differ(versions: &[String]) -> bool {
    versions.iter().collect::<HashSet<_>>().len() == versions.len()
}

#[test]
fn comments_tests_and_formatting_are_not_part_of_the_version() {
    let made = small_crate("unchanged");
    let version = made.version().unwrap();
    assert_eq!(version.len(), 16);

    made.write(
        "src/lib.rs",
        "//! About the crate.\n\npub mod quest;\n\n/// How many.\n// As counted.\n#[doc(hidden)]\npub fn limit() -> u32 {\n    5 // five\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn limits() { assert_eq!(super::limit(), 5); }\n}\n\n\
         #[cfg(test)]\nfn only_for_tests() -> u32 { 7 }\n\n\
         #[cfg(any(test, feature = \"test-support\"))]\npub mod test_support;\n",
    );
    // A module only tests compile is not read: its file may be anything.
    made.write("src/test_support.rs", "this is no Rust at all");
    made.write("src/quest/names.rs", "pub fn trim( name : &str ) -> &str\n{\n    name . trim( )\n}\n");
    // Items of the tests of every kind, among the code and inside an impl.
    made.write(
        "src/quest/inline/deep.rs",
        "#[cfg(test)]\nuse std::collections::{HashMap, HashSet};\n\
         #[cfg(test)]\nconst EXPECTED: [u32; 2] = { [1, 2] };\n\
         #[cfg(test)]\npub(crate) struct Fixture { pub at: u32 }\n\
         #[cfg(test)]\nimpl<const N: usize> From<[u32; N]> for Fixture { fn from(_: [u32; N]) -> Self { Fixture { at: 1 } } }\n\
         #[cfg(test)]\nconst _: () = ();\n\
         #[cfg(test)]\nstatic mut COUNTED: u32 = 0;\n\
         #[cfg(test)]\ntype Pair = (u32, u32);\n\
         #[cfg(test)]\npub(crate) enum Kind { One }\n\
         #[cfg(test)]\nunion Either { whole: u32, part: u8 }\n\
         #[cfg(test)]\nunsafe fn raw() {}\n\
         #[cfg(test)]\nmacro_rules! check { ($file:literal) => { include_str!($file) }; }\n\
         /// The attributes on an item of the tests go with it, before its mark and after.\n\
         #[allow(dead_code)]\n#[cfg(test)]\n#[inline]\nfn marked() {}\n\
         pub fn radius() -> f64 { 20.0 }\n\
         pub struct Circle;\n\
         impl Circle {\n    #[cfg(test)]\n    fn for_tests() -> Circle { Circle }\n}\n",
    );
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
    let make = "macro_rules! make { ($item:item) => { $item }; }\n";
    let changes = [
        ("src/lib.rs", LIB.replace("5", "6")),
        ("src/quest.rs", QUEST.replace("seen + 1", "seen + 2")),
        // A module written inside another file.
        ("src/quest.rs", QUEST.replace("0.5", "0.25")),
        ("src/quest/names.rs", NAMES.replace("trim()", "trim_start()")),
        // The file of a module that a module written inside another file declares.
        ("src/quest/inline/deep.rs", DEEP.replace("20.0", "30.0")),
        // Code that is compiled under a condition other than tests is code, also one that
        // names tests among others.
        ("src/lib.rs", format!("{LIB}#[cfg(unix)]\npub fn extra() {{}}\n")),
        ("src/lib.rs", format!("{LIB}#[cfg(any(test, feature = \"extra\"))]\npub fn extra() {{}}\n")),
        ("src/lib.rs", format!("{LIB}pub fn extra() {{}}\n")),
        // What is said of the whole file is code, and so is a mark whose name only starts as a
        // doc comment's does.
        ("src/lib.rs", format!("#![no_std]\n{LIB}")),
        ("src/lib.rs", format!("{LIB}#[documented]\npub fn extra() {{}}\n")),
        // `&&` is not `& &`.
        ("src/lib.rs", format!("{LIB}pub fn both(a: bool, b: bool) -> bool {{ a && b }}\n")),
        ("src/lib.rs", format!("{LIB}pub fn both(a: bool, b: bool) -> bool {{ a & &b }}\n")),
        // `pick(0)` is not `pick[0]`, and `make!(ab)` is not `make!(a b)`.
        ("src/lib.rs", format!("{LIB}pub fn first() -> u32 {{ pick(0) }}\n")),
        ("src/lib.rs", format!("{LIB}pub fn first() -> u32 {{ pick[0] }}\n")),
        ("src/lib.rs", format!("{LIB}make!(ab);\n")),
        ("src/lib.rs", format!("{LIB}make!(a b);\n")),
        // What a macro is given, and what it is made of, is not looked into: a doc comment and
        // an item of the tests there are part of the version.
        ("src/lib.rs", format!("{LIB}{make}make! {{ pub fn made() {{}} }}\n")),
        ("src/lib.rs", format!("{LIB}{make}make! {{ /// Made.\n pub fn made() {{}} }}\n")),
        (
            "src/lib.rs",
            format!("{LIB}{make}make! {{ #[cfg(test)] fn helper() {{}} pub fn made() {{}} }}\n"),
        ),
        ("src/lib.rs", format!("{LIB}macro_rules! both {{ () => {{ pub fn made() {{}} }}; }}\n")),
        (
            "src/lib.rs",
            format!("{LIB}macro_rules! both {{ () => {{ #[cfg(test)] fn helper() {{}} pub fn made() {{}} }}; }}\n"),
        ),
    ];
    let mut versions = vec![version];
    for (path, text) in &changes {
        let made = small_crate("code");
        made.write(path, text);
        versions.push(made.version().unwrap());
    }
    assert!(all_differ(&versions), "{versions:?}");

    // An item of the tests ends where it ends: what follows it is the code it is without it.
    let changed = LIB.replace("5", "8");
    let plain = small_crate("code-plain");
    plain.write("src/lib.rs", &changed);
    for item in [
        "#[cfg(test)]\nconst EXPECTED: [u32; 1] = { [1] };\n",
        "#[cfg(test)]\nfn check() {}\n",
        "#[cfg(test)]\nuse std::{fmt, io};\n",
        "#[cfg(test)]\nmod tests { fn check() {} }\n",
    ] {
        let with_item = small_crate("code-item");
        with_item.write("src/lib.rs", &format!("{item}{changed}"));
        assert_eq!(with_item.version().unwrap(), plain.version().unwrap(), "{item}");
    }
    assert!(!versions.contains(&plain.version().unwrap()));

    // Code at the end of one file is not that code at the start of the next.
    let (at_the_end, at_the_start) = (small_crate("code-end"), small_crate("code-start"));
    at_the_end.write("src/quest/names.rs", &format!("{NAMES}pub fn moved() {{}}\n"));
    at_the_start.write("src/quest/inline/deep.rs", &format!("pub fn moved() {{}}\n{DEEP}"));
    assert_ne!(at_the_end.version().unwrap(), at_the_start.version().unwrap());
}

/// Only an item is left out for its mark. Anything else marked for tests stays, and so does
/// all that follows it.
#[test]
fn a_mark_for_tests_on_what_is_no_item_leaves_nothing_out() {
    // Each has the mark on something that is no item, and code with a 1 in it after that.
    for code in [
        // A block, a parameter of a type (first and after another), an arm (plain and with a
        // condition) and a field: none ends where an item would.
        "pub fn level() -> u32 { #[cfg(test)] const { assert!(true) } let seen = 1; seen }",
        "pub struct Held<#[cfg(test)] const N: usize, T> { held: T }\npub fn level() -> u32 { 1 }\nconst MOST: u32 = 60;",
        "pub struct Held<T, #[cfg(test)] const N: usize> { held: T }\npub fn level() -> u32 { 1 }\nconst MOST: u32 = 60;",
        "pub fn level(union: u32) -> u32 { match union { #[cfg(test)] union => 0, other => { other + 1 } } }",
        "pub fn level(union: u32) -> u32 { match union { #[cfg(test)] union if union > 3 => 0, other => { other + 1 } } }",
        "pub struct Seen { #[cfg(test)] union: u32, levels: [u32; 1] }",
        "pub fn level(seen: (#[cfg(test)] u32, [u32; 1])) {}",
        // A parameter without a name, as the 2015 edition has them: no item is in parentheses.
        "pub trait Levels { fn level(#[cfg(test)] impl Clone, Held<{ 1 }>, u8); }",
    ] {
        assert_ne!(version_with_names(code), version_with_names(&code.replace('1', "2")), "{code}");
    }
    // The mark itself is part of the code then: with it the field is only there for tests.
    assert_ne!(
        version_with_names("pub struct Seen { #[cfg(test)] extra: u32 }"),
        version_with_names("pub struct Seen { extra: u32 }")
    );

    // An item of the tests takes the attributes on it along: none is left for the next item.
    let plain = version_with_names("pub fn level() -> u32 { 1 }");
    assert_eq!(
        version_with_names("#[cfg(windows)]\n#[cfg(test)]\nfn helper() {}\npub fn level() -> u32 { 1 }"),
        plain
    );
    assert_ne!(version_with_names("#[cfg(windows)]\npub fn level() -> u32 { 1 }"), plain);

    // An item can come first in a file after what is said of the whole file.
    assert_eq!(
        version_with_names("#![allow(dead_code)]\n#[cfg(test)]\nmod tests {}\npub fn level() -> u32 { 1 }"),
        version_with_names("#![allow(dead_code)]\npub fn level() -> u32 { 1 }")
    );
}

/// A module's file is found where the compiler finds it.
#[test]
fn the_file_of_a_module_is_found_by_its_name() {
    let made = small_crate("named");
    // A module named like a crate's root, with a module of its own; one with a raw name; one
    // written here with a raw name, that declares a module; one in a `mod.rs`; and one named
    // `mod`, whose file is a `mod.rs` that is not one.
    made.write(
        "src/quest.rs",
        &format!("{QUEST}pub mod lib;\npub mod r#gen;\npub mod r#try {{ pub mod under; }}\npub mod folder;\n"),
    );
    made.write("src/lib.rs", &format!("{LIB}pub mod r#mod;\n"));
    let files = [
        ("src/quest/lib.rs", "pub mod under;\n"),
        ("src/quest/lib/under.rs", "pub fn depth() -> u32 { 1 }\n"),
        ("src/quest/gen.rs", "pub fn made() -> u32 { 1 }\n"),
        ("src/quest/try/under.rs", "pub fn tried() -> u32 { 1 }\n"),
        ("src/quest/folder/mod.rs", "pub mod within;\n"),
        ("src/quest/folder/within.rs", "pub fn held() -> u32 { 1 }\n"),
        ("src/mod.rs", "pub mod child;\n"),
        ("src/mod/child.rs", "pub fn born() -> u32 { 1 }\n"),
    ];
    for (path, text) in files {
        made.write(path, text);
    }
    let mut versions = vec![made.version().unwrap()];

    // Each file that holds code is part of the version.
    for (path, text) in files.iter().filter(|(_, text)| text.contains('1')) {
        made.write(path, &text.replace('1', "2"));
        versions.push(made.version().unwrap());
    }
    assert!(versions.len() == 6 && all_differ(&versions), "{versions:?}");

    // Two files for one module: the compiler refuses it too.
    made.write("src/quest/gen/mod.rs", "pub fn made() -> u32 { 3 }\n");
    assert!(made.version().unwrap_err().contains("mod gen is not one file"));
}

#[test]
fn a_file_the_code_compiles_in_is_part_of_the_version() {
    let made = small_crate("tables");
    // Compiled in as text and as bytes, by a raw name and by a path; among a macro's arguments;
    // in a macro's definition; and after a `use` that imports nothing.
    made.write(
        "src/lib.rs",
        &format!(
            "{LIB}const NAMES: &str = include_str!(\"names.txt\");\n\
             const ZONES: &[u8] = std::include_bytes!(\"tables/zones.bin\");\n\
             const AREAS: &str = r#include_str!(\"areas.txt\");\n\
             const RANKS: &str = concat!(include_str!(\"ranks.txt\"), \"!\");\n\
             macro_rules! header {{ () => {{ include_str!(\"header.txt\") }}; }}\n\
             pub fn letters<'a>(of: &'a str) -> impl Iterator<Item = char> + use<'a> {{ include_str!(\"letters.txt\").chars().chain(of.chars()) }}\n"
        ),
    );
    let files = [
        ("src/names.txt", "Hogger\n"),
        ("src/tables/zones.bin", "1,Elwynn\n"),
        ("src/areas.txt", "Goldshire\n"),
        ("src/ranks.txt", "Elite\n"),
        ("src/header.txt", "id,name\n"),
        ("src/letters.txt", "abc\n"),
    ];
    for (path, text) in files {
        made.write(path, text);
    }
    let mut versions = vec![made.version().unwrap()];

    // A change that keeps each file's length.
    for (path, text) in files {
        made.write(path, &text.to_uppercase());
        versions.push(made.version().unwrap());
    }
    assert!(all_differ(&versions), "{versions:?}");

    // Where one file ends and the next starts is part of it too.
    let split = |first: &str, second: &str| {
        let made = small_crate("tables-split");
        made.write(
            "src/lib.rs",
            &format!("{LIB}const A: &str = include_str!(\"a.txt\");\nconst B: &str = include_str!(\"b.txt\");\n"),
        );
        made.write("src/a.txt", first);
        made.write("src/b.txt", second);
        made.version().unwrap()
    };
    assert_ne!(split("ab", "c"), split("a", "bc"));
}

#[test]
fn what_cannot_be_followed_is_an_error() {
    let failing = |path: &str, text: &str| {
        let made = small_crate("errors");
        made.write("src/names.txt", "Hogger\n");
        made.write(path, text);
        made.version().expect_err(text)
    };
    let cases = [
        // A module's file somewhere else.
        ("#[path]", "src/lib.rs", "#[path = \"elsewhere.rs\"]\nmod quest;\n"),
        ("#[path]", "src/lib.rs", "#[r#path = \"elsewhere.rs\"]\nmod quest;\n"),
        ("#[path]", "src/lib.rs", "#[cfg_attr(unix, path = \"elsewhere.rs\")]\nmod quest;\n"),
        (
            "#[path]",
            "src/lib.rs",
            "#[cfg_attr(unix, r#cfg_attr(all(), inline, path = \"elsewhere.rs\"))]\nmod quest;\n",
        ),
        ("mod missing is not one file", "src/lib.rs", "pub mod quest;\nmod missing;\n"),
        // A module where no file is looked for.
        (
            "mod hidden is declared where",
            "src/quest.rs",
            "pub fn level() -> u32 {\n    mod hidden;\n    1\n}\n",
        ),
        (
            "a macro is given or makes a module",
            "src/quest.rs",
            "macro_rules! module { ($name:ident) => { mod $name; }; }\n",
        ),
        (
            "a macro is given or makes a module",
            "src/quest.rs",
            "macro_rules! declare { ($kind:ident $name:ident) => { $kind $name; }; }\ndeclare!(mod hidden);\n",
        ),
        (
            "a macro is given or makes a module",
            "src/quest.rs",
            "macro_rules! outline { ($kind:ident $name:ident {}) => { $kind $name; }; }\noutline!(mod hidden {});\n",
        ),
        // Code and files compiled in by a name that is not written out.
        ("include! compiles code in", "src/quest.rs", "include!(\"generated.rs\");\n"),
        ("include! compiles code in", "src/quest.rs", "r#include!(\"generated.rs\");\n"),
        (
            "include! compiles code in",
            "src/quest.rs",
            "macro_rules! generated { () => { include!(\"generated.rs\"); }; }\n",
        ),
        (
            "cannot read which file include_str!",
            "src/quest.rs",
            "const TABLE: &str = include_str!(concat!(\"a\", \".csv\"));\n",
        ),
        (
            "cannot read which file include_str!",
            "src/quest.rs",
            "const TABLE: &str = include_str!(\"na\\x6des.txt\");\n",
        ),
        (
            "cannot read which file include_str!",
            "src/quest.rs",
            "macro_rules! table { ($file:literal) => { include_str!($file) }; }\n",
        ),
        ("gone.csv", "src/quest.rs", "const TABLE: &str = include_str!(\"gone.csv\");\n"),
        // A macro that compiles a file in, under another name or called by another macro.
        (
            "include_str is named without being called",
            "src/quest.rs",
            "use std::include_str as text;\nconst TABLE: &str = text!(\"../names.txt\");\n",
        ),
        (
            "include_bytes is named without being called",
            "src/quest.rs",
            "use std::{fmt, r#include_bytes as bytes};\n",
        ),
        (
            "include_str is named without being called",
            "src/quest.rs",
            "macro_rules! call { ($name:ident, $file:literal) => { $name!($file) }; }\nconst TABLE: &str = call!(include_str, \"../names.txt\");\n",
        ),
        (
            "option_env is named without being called",
            "src/quest.rs",
            "macro_rules! call { ($name:ident) => { $name!(\"REALM\") }; }\nconst REALM: Option<&str> = call!(option_env);\n",
        ),
        // What the environment says when the crate is built.
        (
            "env! takes a value from the environment",
            "src/quest.rs",
            "pub const BUILT_FOR: &str = env!(\"TARGET_REALM\");\n",
        ),
        (
            "env! takes a value from the environment",
            "src/quest.rs",
            "pub const BUILT_IN: &str = r#env!(\"CARGO_MANIFEST_DIR\");\n",
        ),
        (
            "env! takes a value from the environment",
            "src/quest.rs",
            "pub const BUILT_FOR: &str = concat!(env!(\"TARGET_REALM\"), \"!\");\n",
        ),
        (
            "env! takes a value from the environment",
            "src/quest.rs",
            "macro_rules! realm { () => { env!(\"TARGET_REALM\") }; }\n",
        ),
        (
            "option_env! takes a value",
            "src/quest.rs",
            "pub const BUILT_FOR: Option<&str> = option_env!(\"TARGET_REALM\");\n",
        ),
        // Code that is no Rust.
        ("quest.rs", "src/quest.rs", "pub fn broken( {\n"),
    ];
    for (said, path, text) in cases {
        let error = failing(path, text);
        assert!(error.contains(said), "{text}: {error}");
    }
}

/// The version this build was made with is the one the rules give for this crate now: the build
/// script runs again when a file it hashed changes.
#[test]
fn the_crate_carries_the_version_of_its_own_code() {
    let hashed = observer_version::of_the_observers(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();

    assert_eq!(hashed.version, corrections_observe::OBSERVER_VERSION);
    // It read the observers, the decoder, the codec and the tables, and no test helper.
    let read = |name: &str| hashed.files.iter().any(|file| file.to_string_lossy().replace('\\', "/").ends_with(name));
    for name in [
        "src/observers/quest/objectives.rs",
        "trace-data/src/cbor.rs",
        "spill/src/codec.rs",
        "resources/UiMap.1.60.1.70009.csv",
    ] {
        assert!(read(name), "{name} is not part of the version");
    }
    assert!(!read("src/test_support.rs"));
}

/// A crate the observers are built from and that is not hashed could change what is observed
/// without the version changing.
#[test]
fn every_crate_of_this_workspace_that_the_observers_are_built_from_is_hashed() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let asked = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
        .current_dir(manifest)
        .output()
        .expect("cargo runs");
    assert!(asked.status.success(), "{}", String::from_utf8_lossy(&asked.stderr));
    let metadata: serde_json::Value = serde_json::from_slice(&asked.stdout).unwrap();
    let directory = |path: &str| Path::new(path).canonicalize().unwrap_or_else(|error| panic!("{path}: {error}"));
    // Each crate of the workspace by its directory, with the crates of the workspace it is built
    // from: not those of its tests or its build script.
    let crates: Vec<(PathBuf, Vec<PathBuf>)> = metadata["packages"]
        .as_array()
        .expect("the packages")
        .iter()
        .map(|package| {
            let own = directory(package["manifest_path"].as_str().unwrap()).parent().unwrap().to_owned();
            let built_from = package["dependencies"].as_array().unwrap().iter();
            let built_from = built_from
                .filter(|dependency| dependency["kind"].is_null())
                .filter_map(|dependency| dependency["path"].as_str());
            (own, built_from.map(directory).collect())
        })
        .collect();

    let mut built_from = BTreeSet::from([directory(env!("CARGO_MANIFEST_DIR"))]);
    let mut to_follow: Vec<PathBuf> = built_from.iter().cloned().collect();
    while let Some(next) = to_follow.pop() {
        let (_, needs) = crates
            .iter()
            .find(|(own, _)| *own == next)
            .unwrap_or_else(|| panic!("{} is no crate of the workspace", next.display()));
        for needed in needs {
            if built_from.insert(needed.clone()) {
                to_follow.push(needed.clone());
            }
        }
    }

    let hashed: BTreeSet<PathBuf> = OBSERVER_CRATES.iter().map(|path| directory(&manifest.join(path).to_string_lossy())).collect();
    assert_eq!(hashed, built_from, "add the crate to OBSERVER_CRATES in build/observer_version.rs");
    assert!(built_from.len() > 1, "{built_from:?}");
}
