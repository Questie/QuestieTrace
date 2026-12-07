//! The observer version: a hash of the code that decides what is observed in a submission.
//!
//! A run keeps what it observed, and may only use it again while this version is the one that
//! observed it. The hash therefore covers everything that can change an observation, and leaves
//! out what cannot, so that an edit to a test or a comment does not cost a run every stored
//! observation:
//!
//! - **In:** the code of the crates given, module by module from their `lib.rs`, and every file
//!   that code compiles in (`include_str!` and the macros of [`Includes`]).
//! - **Out:** items that only tests compile, comments, doc comments and formatting.
//! - **Not seen:** dependencies from crates.io. A new version of one that changes what is
//!   observed needs the store emptied by hand.
//!
//! Anything this cannot follow is an error, never a guess: a module in a file it cannot find,
//! a `#[path]`, a file compiled in under a name it cannot read.

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use quote::ToTokens;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use syn::{Attribute, Item};

/// The macros of the hashed crates that compile a file in, each with the directory its argument
/// is under.
pub struct Includes<'a>(pub &'a [(&'a str, PathBuf)]);

/// Everything that was hashed, for the build script to watch.
pub struct Hashed {
    /// The first 16 hex digits of the hash.
    pub version: String,
    pub files: Vec<PathBuf>,
}

/// Hashes the crates whose `lib.rs` files are given.
pub fn observer_version(libs: &[PathBuf], includes: &Includes) -> Result<Hashed, String> {
    let mut hasher = Sha256::new();
    let mut files = Vec::new();
    for lib in libs {
        let crate_dir = lib
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| format!("{}: not src/lib.rs of a crate", lib.display()))?;
        hash_module(lib, crate_dir, includes, &mut hasher, &mut files)?;
    }
    let version = hasher.finalize()[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Hashed { version, files })
}

/// Hashes one module file, the files it compiles in, and the module files it declares.
fn hash_module(file: &Path, crate_dir: &Path, includes: &Includes, hasher: &mut Sha256, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let source = std::fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let mut parsed = syn::parse_file(&source).map_err(|error| format!("{}: {error}", file.display()))?;
    files.push(file.to_owned());

    // Where the files of the modules this one declares are.
    let own_directory = file.parent().expect("a file is in a directory");
    let is_root = matches!(file.file_name().and_then(|name| name.to_str()), Some("lib.rs" | "mod.rs" | "main.rs"));
    let children_directory = if is_root {
        own_directory.to_owned()
    } else {
        own_directory.join(file.file_stem().expect("a file has a name"))
    };
    let mut children = Vec::new();
    without_tests(&mut parsed.items, &children_directory, file, &mut children)?;

    let tokens = without_docs(parsed.into_token_stream());
    // The path keeps two files with the same code apart, wherever the crate is checked out.
    let name = file.strip_prefix(crate_dir).unwrap_or(file);
    hasher.update(name.to_string_lossy().replace('\\', "/").as_bytes());
    hasher.update([0]);
    hasher.update(tokens.to_string().as_bytes());
    hasher.update([0]);

    let mut included = Vec::new();
    included_files(tokens, own_directory, includes, false, file, &mut included)?;
    for path in included {
        let bytes = std::fs::read(&path).map_err(|error| format!("{}: compiles in {}: {error}", file.display(), path.display()))?;
        hasher.update(bytes.len().to_le_bytes());
        hasher.update(&bytes);
        files.push(path);
    }
    for child in children {
        hash_module(&child, crate_dir, includes, hasher, files)?;
    }
    Ok(())
}

/// Removes the items only tests compile, here and in the modules written in this file, and
/// collects the files of the modules declared here.
fn without_tests(items: &mut Vec<Item>, directory: &Path, file: &Path, children: &mut Vec<PathBuf>) -> Result<(), String> {
    items.retain(|item| !only_in_tests(attributes(item)));
    for item in items {
        let Item::Mod(module) = item else { continue };
        if module.attrs.iter().any(|attribute| attribute.path().is_ident("path")) {
            return Err(format!(
                "{}: mod {} has a #[path], which the observer version cannot follow",
                file.display(),
                module.ident
            ));
        }
        let name = module.ident.to_string();
        match &mut module.content {
            Some((_, inner)) => without_tests(inner, &directory.join(&name), file, children)?,
            None => {
                let candidates = [directory.join(format!("{name}.rs")), directory.join(&name).join("mod.rs")];
                let found: Vec<&PathBuf> = candidates.iter().filter(|path| path.is_file()).collect();
                match found.as_slice() {
                    [one] => children.push((*one).clone()),
                    _ => return Err(format!("{}: mod {name} is not one file under {}", file.display(), directory.display())),
                }
            }
        }
    }
    Ok(())
}

fn attributes(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

/// Whether an item is compiled for tests only: `#[cfg(test)]`, or the `test-support` feature a
/// crate turns on for its own tests. Any other condition counts as code.
fn only_in_tests(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        if !attribute.path().is_ident("cfg") {
            return false;
        }
        let Ok(condition) = attribute.parse_args::<TokenStream>() else { return false };
        let condition: String = condition.to_string().split_whitespace().collect();
        condition == "test" || condition == "any(test,feature=\"test-support\")"
    })
}

/// The tokens without doc comments, which are attributes by the time they are tokens.
fn without_docs(tokens: TokenStream) -> TokenStream {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut kept = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        if let Some(length) = doc_attribute(&tokens[at..]) {
            at += length;
            continue;
        }
        kept.push(match &tokens[at] {
            TokenTree::Group(group) => TokenTree::Group(Group::new(group.delimiter(), without_docs(group.stream()))),
            other => other.clone(),
        });
        at += 1;
    }
    kept.into_iter().collect()
}

/// How many tokens a doc attribute at the start of `tokens` takes: `#[doc = ..]`, `#![doc = ..]`.
fn doc_attribute(tokens: &[TokenTree]) -> Option<usize> {
    let is = |token: Option<&TokenTree>, character: char| matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == character);
    if !is(tokens.first(), '#') {
        return None;
    }
    let bracket = if is(tokens.get(1), '!') { 2 } else { 1 };
    let Some(TokenTree::Group(group)) = tokens.get(bracket) else { return None };
    let names_doc = matches!(group.stream().into_iter().next(), Some(TokenTree::Ident(name)) if name == "doc");
    (group.delimiter() == Delimiter::Bracket && names_doc).then_some(bracket + 1)
}

/// The files `tokens` compile in. `in_macro` is set inside a `macro_rules!`, where a file's name
/// is an argument yet to come: such a macro has to be one of `includes`, which says where its
/// files are.
fn included_files(tokens: TokenStream, directory: &Path, includes: &Includes, in_macro: bool, file: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let ident = |at: Option<usize>| match at.map(|at| &tokens[at]) {
        Some(TokenTree::Ident(name)) => Some(name.to_string()),
        _ => None,
    };
    let bang = |at: Option<usize>| matches!(at.map(|at| &tokens[at]), Some(TokenTree::Punct(punct)) if punct.as_char() == '!');
    for (at, token) in tokens.iter().enumerate() {
        let TokenTree::Group(group) = token else { continue };
        let unreadable = |name: &str| format!("{}: the observer version cannot read which file {name}! compiles in", file.display());
        let literal = || syn::parse2::<syn::LitStr>(group.stream()).map(|literal| literal.value()).ok();

        // `macro_rules! name { .. }`: the group defines `name`.
        let defined = match (ident(at.checked_sub(3)), bang(at.checked_sub(2)), ident(at.checked_sub(1))) {
            (Some(keyword), true, Some(name)) if keyword == "macro_rules" => Some(name),
            _ => None,
        };
        if let Some(name) = &defined {
            if compiles_in(group.stream()) && !includes.0.iter().any(|(known, _)| known == name) {
                return Err(format!(
                    "{}: macro {name} compiles files in, and the observer version does not know where from: add it to the build script",
                    file.display()
                ));
            }
        }
        // `name!(..)`: the group is what `name` is given.
        let invoked = match (ident(at.checked_sub(2)), bang(at.checked_sub(1))) {
            (Some(name), true) => Some(name),
            _ => None,
        };
        match invoked.as_deref() {
            // Its file is the macro's argument, read where the macro is used.
            Some("include_str" | "include_bytes" | "include") if in_macro => {}
            Some(name @ ("include_str" | "include_bytes" | "include")) => found.push(directory.join(literal().ok_or_else(|| unreadable(name))?)),
            Some(name) => {
                if let Some((_, base)) = includes.0.iter().find(|(known, _)| *known == name) {
                    found.push(base.join(literal().ok_or_else(|| unreadable(name))?));
                }
            }
            None => {}
        }
        included_files(group.stream(), directory, includes, in_macro || defined.is_some(), file, found)?;
    }
    Ok(())
}

/// Whether `tokens` compile a file in, at any depth.
fn compiles_in(tokens: TokenStream) -> bool {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    tokens.iter().enumerate().any(|(at, token)| match token {
        TokenTree::Ident(name) => {
            let includes = name == "include_str" || name == "include_bytes" || name == "include";
            includes && matches!(tokens.get(at + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '!')
        }
        TokenTree::Group(group) => compiles_in(group.stream()),
        _ => false,
    })
}
