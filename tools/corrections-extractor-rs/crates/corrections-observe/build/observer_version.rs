//! The observer version: a hash of the code that decides what is observed in a submission.
//!
//! A run keeps what it observed, and may only use it again while this version is the one that
//! observed it. The hash therefore covers everything that can change an observation, and leaves
//! out what cannot, so that an edit to a test or a comment does not cost a run every stored
//! observation:
//!
//! - **In:** the tokens of the crates given, module by module from their `lib.rs`, and every
//!   file that code compiles in with `include_str!` or `include_bytes!`.
//! - **Out:** comments and formatting, which are no tokens; doc comments; and items that only
//!   tests compile (`#[cfg(test)]`, or the `test-support` feature a crate turns on for its own
//!   tests). An item is left out only where it is certain to be one and where it ends: anything
//!   else marked for tests stays in, mark and all. Inside a macro's definition or its arguments
//!   nothing is left out: what a macro makes of its input is not for this to know.
//! - **Refused:** what this cannot follow is a build error, never a guess. A module whose file
//!   it cannot find; `#[path]`; a module declared inside a function, or given to or made by a
//!   macro; `include!`; a file compiled in under a name that is not written out as plain text;
//!   `include_str`, `include_bytes` or `option_env` named without being called, which is how
//!   one is given another name or handed to a macro; `env!` and `option_env!`.
//! - **Not seen:**
//!   - The toolchain, the dependencies from crates.io and the manifests (edition, features).
//!     One that changed what is observed would need the store emptied by hand. Hashing them
//!     would cost every run its store on every update, for a change that is not known to have
//!     happened.
//!   - The values of `cfg!`: a build for another platform or profile has the same version.
//!   - What a name stands for. Macros are known by their names: `include!` or `env!` under
//!     another name, or handed to a macro by name, and a macro of another crate that compiles
//!     a file in, pass unseen.
//!   - How code is written, where a macro can tell: `line!`, `column!`, `stringify!` of more
//!     than a word, and a derive that reads doc comments.
//!
//! Only the tokens are read, never a parse of them: the version does not depend on how a
//! library prints code back.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Everything that was hashed, for the build script to watch.
pub struct Hashed {
    /// The first 16 hex digits of the hash.
    pub version: String,
    pub files: Vec<PathBuf>,
}

/// The observer version of the corrections extractor, from the directory of the
/// `corrections-observe` crate. Hashed are that crate; trace-data, which decodes what the
/// observers read; and spill, whose codec writes what was observed as bytes.
///
/// trace-pack is not: it rebuilds a packed submission before trace-data decodes it, and what it
/// gives is checked against the pack's index when it is read (`trace_pack::source`). The
/// fingerprint an observation is kept under is of what was read.
pub fn of_the_observers(manifest: &Path) -> Result<Hashed, String> {
    let libs: Vec<PathBuf> = OBSERVER_CRATES.iter().map(|crate_dir| manifest.join(crate_dir).join("src/lib.rs")).collect();
    observer_version(&libs)
}

/// The crates that are hashed, from the directory of `corrections-observe`: itself and every
/// crate of this workspace it is built from. A test holds the list to what Cargo says.
pub const OBSERVER_CRATES: [&str; 3] = [".", "../trace-data", "../spill"];

/// Hashes the crates whose `lib.rs` files are given.
pub fn observer_version(libs: &[PathBuf]) -> Result<Hashed, String> {
    let mut hasher = Sha256::new();
    let mut files = Vec::new();
    for lib in libs {
        // The modules a crate's root declares are beside it.
        let beside = lib.parent().ok_or_else(|| format!("{}: not a file in a directory", lib.display()))?;
        hash_module(lib, beside, &mut hasher, &mut files)?;
    }
    let version = hasher.finalize()[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Hashed { version, files })
}

/// Hashes one module file, the files it compiles in, and the module files it declares, which
/// are under `modules_directory`.
fn hash_module(file: &Path, modules_directory: &Path, hasher: &mut Sha256, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let source = std::fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let tokens: TokenStream = source.parse().map_err(|error| format!("{}: {error}", file.display()))?;
    files.push(file.to_owned());
    let code = code_of(tokens, Within::Items);

    // Where the file is does not go in: the modules its code declares say which file comes
    // next. A file ends with a token of no text, which keeps code at the end of one apart from
    // the same code at the start of the next.
    hash_tokens(&code, hasher);
    hasher.update([0]);

    let mut scan = Scan {
        file,
        included: Vec::new(),
        modules: Vec::new(),
    };
    scan.walk(&code, Place::Items(modules_directory.to_owned()))?;

    for path in scan.included {
        let bytes = std::fs::read(&path).map_err(|error| format!("{}: compiles in {}: {error}", file.display(), path.display()))?;
        // The length keeps the end of one file apart from the start of the next.
        hasher.update(bytes.len().to_le_bytes());
        hasher.update(&bytes);
        files.push(path);
    }
    for (module, its_modules) in scan.modules {
        hash_module(&module, &its_modules, hasher, files)?;
    }
    Ok(())
}

/// Feeds tokens to the hash as what they are: each word, mark and literal as written, each
/// group with its brackets. Whether a mark is joined to the next tells `&&` from `& &`.
fn hash_tokens(tokens: &[TokenTree], hasher: &mut Sha256) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => {
                let (open, close) = brackets(group.delimiter());
                hasher.update(open.as_bytes());
                hash_tokens(&group.stream().into_iter().collect::<Vec<_>>(), hasher);
                hasher.update(close.as_bytes());
            }
            TokenTree::Ident(word) => hasher.update(word.to_string().as_bytes()),
            TokenTree::Punct(mark) => {
                let mut text = [0; 4];
                hasher.update(mark.as_char().encode_utf8(&mut text).as_bytes());
                hasher.update([u8::from(mark.spacing() == Spacing::Joint)]);
            }
            TokenTree::Literal(literal) => hasher.update(literal.to_string().as_bytes()),
        }
        hasher.update([0]);
    }
}

fn brackets(delimiter: Delimiter) -> (&'static str, &'static str) {
    match delimiter {
        Delimiter::Parenthesis => ("(", ")"),
        Delimiter::Brace => ("{", "}"),
        Delimiter::Bracket => ("[", "]"),
        Delimiter::None => ("", ""),
    }
}

/// Tokens as text without spaces, to compare an attribute with one that is known.
fn text_of(tokens: TokenStream) -> String {
    tokens
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => {
                let (open, close) = brackets(group.delimiter());
                format!("{open}{}{close}", text_of(group.stream()))
            }
            other => other.to_string(),
        })
        .collect()
}

fn is_mark(token: Option<&TokenTree>, character: char) -> bool {
    matches!(token, Some(TokenTree::Punct(mark)) if mark.as_char() == character)
}

fn is_braces(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

/// The word a token is, as it is written: `r#type` is not the word `type`.
fn word(token: Option<&TokenTree>) -> Option<String> {
    match token {
        Some(TokenTree::Ident(word)) => Some(word.to_string()),
        _ => None,
    }
}

/// The name a token is: `r#path` names what `path` names. For what the compiler looks up by
/// its name: a macro, an attribute, the file of a module.
fn name(token: Option<&TokenTree>) -> Option<String> {
    word(token).map(|word| word.strip_prefix("r#").map(str::to_owned).unwrap_or(word))
}

/// Words that name nothing. One of them after `union`, which is also a name, tells that no
/// union is declared there: `union if ..` is an arm of a match.
const KEYWORDS: [&str; 52] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn",
    "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return", "self", "Self",
    "static", "struct", "super", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Whether a token is a word that can be the name of an item.
fn is_name(token: Option<&TokenTree>) -> bool {
    word(token).is_some_and(|word| !KEYWORDS.contains(&word.as_str()))
}

/// The attribute that starts `tokens`, as (how many tokens it takes, what is in its brackets).
/// `#[..]` and `#![..]`.
fn attribute(tokens: &[TokenTree]) -> Option<(usize, TokenStream)> {
    if !is_mark(tokens.first(), '#') {
        return None;
    }
    let bracket = if is_mark(tokens.get(1), '!') { 2 } else { 1 };
    match tokens.get(bracket) {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Bracket => Some((bracket + 1, group.stream())),
        _ => None,
    }
}

/// The attributes `#[..]` that start `tokens` one after the other, each as the text in its
/// brackets, and how many tokens they take together. They are all on what follows them.
fn attributes(tokens: &[TokenTree]) -> (usize, Vec<String>) {
    let (mut length, mut texts) = (0, Vec::new());
    while let Some((taken, inside)) = attribute(&tokens[length..]).filter(|(taken, _)| *taken == 2) {
        length += taken;
        texts.push(text_of(inside));
    }
    (length, texts)
}

fn is_doc(attribute: &str) -> bool {
    attribute.starts_with("doc=") || attribute.starts_with("doc(")
}

/// What tokens are within, which decides what may be left out of them.
#[derive(Clone, Copy, PartialEq)]
enum Within {
    /// A file, or braces: items are here, among fields, arms and statements.
    Items,
    /// Parentheses or square brackets: no item is here.
    NoItems,
    /// A macro's definition or its arguments: nothing is left out.
    Macro,
}

/// The tokens that are code: without doc comments, which are attributes by the time they are
/// tokens, and without the items only tests compile.
fn code_of(tokens: TokenStream, within: Within) -> Vec<TokenTree> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut code = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        if within != Within::Macro {
            // An inner doc comment, `//!`.
            if let Some((length, inside)) = attribute(&tokens[at..]).filter(|(length, _)| *length == 3) {
                if is_doc(&text_of(inside)) {
                    at += length;
                    continue;
                }
            }
            let (length, marks) = attributes(&tokens[at..]);
            if length > 0 {
                let only_tests = marks
                    .iter()
                    .any(|mark| mark == "cfg(test)" || mark == "cfg(any(test,feature=\"test-support\"))");
                let item = (only_tests && within == Within::Items && may_start_an_item(&tokens[..at]))
                    .then(|| item_length(&tokens[at + length..]))
                    .flatten();
                match item {
                    // The item goes with every attribute on it.
                    Some(item) => at += length + item,
                    // The attributes stay, but for the doc comments among them.
                    None => {
                        let mut kept = at;
                        for mark in &marks {
                            if !is_doc(mark) {
                                code.extend_from_slice(&tokens[kept..kept + 2]);
                            }
                            kept += 2;
                        }
                        at += length;
                    }
                }
                continue;
            }
        }
        code.push(match &tokens[at] {
            TokenTree::Group(group) => {
                // `name!(..)`, `name! {..}` and `macro_rules! name {..}`.
                let before = |back: usize| at.checked_sub(back).and_then(|index| tokens.get(index));
                let invoked = is_mark(before(1), '!');
                let defined = is_mark(before(2), '!') && name(before(3)).as_deref() == Some("macro_rules");
                let inside = match group.delimiter() {
                    _ if within == Within::Macro || invoked || defined => Within::Macro,
                    Delimiter::Brace => Within::Items,
                    _ => Within::NoItems,
                };
                let inner: TokenStream = code_of(group.stream(), inside).into_iter().collect();
                let mut kept = proc_macro2::Group::new(group.delimiter(), inner);
                kept.set_span(group.span());
                TokenTree::Group(kept)
            }
            other => other.clone(),
        });
        at += 1;
    }
    code
}

/// Whether an item may start after `before`, the tokens that come before it where it is: at
/// the start, after what ends an item or a statement, or after an attribute `#![..]`. Not
/// after a comma or a `<`.
///
/// A field, a variant or an arm may start in the same places: this only rules places out.
/// That what starts there is an item is for [`item_length`] to tell from its words.
fn may_start_an_item(before: &[TokenTree]) -> bool {
    match before {
        [] => true,
        [.., last] if is_mark(Some(last), ';') || is_braces(last) => true,
        [.., hash, bang, _] => is_mark(Some(hash), '#') && is_mark(Some(bang), '!'),
        _ => false,
    }
}

/// How many tokens the item takes that starts `tokens`, after its attributes. None when they
/// do not start an item this knows the end of: it is then kept, as code.
///
/// The end is never put after the item's own: what follows an item of the tests is code. So an
/// item is only taken for one when its first words can be nothing else in a file or in braces,
/// and its end is the first place it can end. That may be before its end, in a signature with
/// braces in its generics; the rest is then kept.
fn item_length(tokens: &[TokenTree]) -> Option<usize> {
    let mut at = 0;
    // `pub`, `pub(crate)`.
    if word(tokens.get(at)).as_deref() == Some("pub") {
        at += 1;
        if matches!(tokens.get(at), Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis) {
            at += 1;
        }
    }
    let named = |at: usize| is_name(tokens.get(at));
    // What kind of item it is decides where it ends.
    let to_semicolon = loop {
        let next = word(tokens.get(at + 1));
        match word(tokens.get(at)).as_deref()? {
            // `const fn`, `unsafe impl`, `async fn`, `extern "C" fn`.
            "unsafe" | "async" => at += 1,
            "const" if matches!(next.as_deref(), Some("fn" | "unsafe" | "async" | "extern")) => at += 1,
            "extern" if next.as_deref() == Some("crate") => break true,
            "extern" if matches!(tokens.get(at + 1), Some(TokenTree::Literal(_))) => at += 2,
            "extern" => at += 1,
            // `const NAME: ..` and `static mut NAME: ..`, not a `const { .. }` block. Their value
            // may hold braces: they end at their semicolon.
            "static" if next.as_deref() == Some("mut") && named(at + 2) && is_mark(tokens.get(at + 3), ':') => break true,
            "const" | "static" if named(at + 1) && is_mark(tokens.get(at + 2), ':') => break true,
            "type" if named(at + 1) => break true,
            "use" => break true,
            // They end at their body, or at a semicolon when they have none. Each is followed
            // by its name: `union` is also a name itself, of a variable say.
            "fn" | "mod" | "trait" | "struct" | "enum" | "union" if named(at + 1) => break false,
            "impl" => break false,
            // `macro_rules! name { .. }` ends at its rules, in whichever brackets.
            "macro_rules" if is_mark(tokens.get(at + 1), '!') && named(at + 2) => {
                return match tokens.get(at + 3) {
                    Some(rules) if is_braces(rules) => Some(at + 4),
                    Some(TokenTree::Group(_)) if is_mark(tokens.get(at + 4), ';') => Some(at + 5),
                    _ => None,
                };
            }
            _ => return None,
        }
    };
    let ends = |token: &TokenTree| is_mark(Some(token), ';') || (!to_semicolon && is_braces(token));
    tokens.iter().skip(at).position(ends).map(|end| at + end + 1)
}

/// Where tokens are in a file.
enum Place {
    /// Among a module's items: a module declared here is in a file under this directory.
    Items(PathBuf),
    /// Inside a function, an impl or anything else: no module may be declared here.
    Elsewhere,
}

/// Which of a macro's groups is walked.
#[derive(Clone, Copy, PartialEq)]
enum MacroPart {
    /// What it is given where it is used.
    Arguments,
    /// Its rules, where it is defined.
    Definition,
}

/// What a walk over a file's code collects.
struct Scan<'a> {
    file: &'a Path,
    /// The files the code compiles in.
    included: Vec<PathBuf>,
    /// The files of the modules it declares, each with the directory its own modules are under.
    modules: Vec<(PathBuf, PathBuf)>,
}

impl Scan<'_> {
    fn error(&self, what: String) -> String {
        format!("{}: {what}", self.file.display())
    }

    /// Walks `tokens`, which are at `place`.
    fn walk(&mut self, tokens: &[TokenTree], place: Place) -> Result<(), String> {
        for (at, token) in tokens.iter().enumerate() {
            // An attribute that puts a module's file where this would not look for it.
            if let Some((_, inside)) = attribute(&tokens[at..]) {
                if gives_path(&inside.into_iter().collect::<Vec<_>>()) {
                    return Err(self.error("a #[path] puts a module's file where the observer version cannot follow".into()));
                }
            }
            self.refuse_uncalled(tokens, at)?;
            // `mod name;` and `mod name { .. }`.
            if word(Some(token)).as_deref() == Some("mod") {
                if let Some(module) = name(tokens.get(at + 1)) {
                    let declared = is_mark(tokens.get(at + 2), ';');
                    match (&place, declared) {
                        (Place::Items(directory), true) => {
                            let candidates = [directory.join(format!("{module}.rs")), directory.join(&module).join("mod.rs")];
                            let found: Vec<&PathBuf> = candidates.iter().filter(|path| path.is_file()).collect();
                            match found.as_slice() {
                                // Its own modules are in the directory of its name, whichever
                                // of the two files it is.
                                [one] => self.modules.push(((*one).clone(), directory.join(&module))),
                                _ => return Err(self.error(format!("mod {module} is not one file under {}", directory.display()))),
                            }
                        }
                        (Place::Elsewhere, true) => {
                            return Err(self.error(format!("mod {module} is declared where the observer version cannot follow it")));
                        }
                        (_, false) => {}
                    }
                }
            }
            let TokenTree::Group(group) = token else { continue };
            let inner: Vec<TokenTree> = group.stream().into_iter().collect();

            // What the group is: a macro's arguments or definition, a module's items, or other.
            let before = |back: usize| at.checked_sub(back).and_then(|index| tokens.get(index));
            let invoked = is_mark(before(1), '!').then(|| name(before(2))).flatten();
            let defined = is_mark(before(2), '!') && name(before(3)).as_deref() == Some("macro_rules");
            let module = (group.delimiter() == Delimiter::Brace && word(before(2)).as_deref() == Some("mod"))
                .then(|| name(before(1)))
                .flatten();

            if defined {
                self.walk_macro(&inner, MacroPart::Definition)?;
            } else if let Some(invoked) = &invoked {
                self.invocation(invoked, group.stream())?;
                self.walk_macro(&inner, MacroPart::Arguments)?;
            } else {
                let inside = match (&place, module) {
                    (Place::Items(directory), Some(module)) => Place::Items(directory.join(module)),
                    _ => Place::Elsewhere,
                };
                self.walk(&inner, inside)?;
            }
        }
        Ok(())
    }

    /// A macro that compiles a file in, or reads the environment, is known by its name where
    /// it is called. Named without being called, as `tokens[at]` may be, it can be given
    /// another name (`use std::include_str as text;`) or handed to a macro that calls it.
    fn refuse_uncalled(&self, tokens: &[TokenTree], at: usize) -> Result<(), String> {
        match name(tokens.get(at)) {
            Some(named) if matches!(named.as_str(), "include_str" | "include_bytes" | "option_env") && !is_mark(tokens.get(at + 1), '!') => Err(self.error(
                format!("{named} is named without being called: under another name, or called by a macro, the observer version would not see what it does"),
            )),
            _ => Ok(()),
        }
    }

    /// Walks a macro's arguments, or its definition. Neither may hand over or make a module in
    /// a file, compile a file in by a name that is not written out, or read the environment.
    fn walk_macro(&mut self, tokens: &[TokenTree], part: MacroPart) -> Result<(), String> {
        for (at, token) in tokens.iter().enumerate() {
            self.refuse_uncalled(tokens, at)?;
            if word(Some(token)).as_deref() == Some("mod") {
                // A definition may write `mod name { .. }` or `mod $name { .. }`: the items are
                // there. What a macro is given as a module, it may make a module in a file of.
                let module = if is_mark(tokens.get(at + 1), '$') { at + 2 } else { at + 1 };
                let written_out = word(tokens.get(module)).is_some() && tokens.get(module + 1).is_some_and(is_braces);
                if part == MacroPart::Arguments || !written_out {
                    return Err(self.error("a macro is given or makes a module, which the observer version cannot follow".into()));
                }
            }
            let TokenTree::Group(group) = token else { continue };
            let inner: Vec<TokenTree> = group.stream().into_iter().collect();
            let before = |back: usize| at.checked_sub(back).and_then(|index| tokens.get(index));
            if let Some(invoked) = is_mark(before(1), '!').then(|| name(before(2))).flatten() {
                self.invocation(&invoked, group.stream())?;
            }
            self.walk_macro(&inner, part)?;
        }
        Ok(())
    }

    /// A macro `invoked` with `arguments`: the file it compiles in, when it is one of those
    /// that do, and what it may not be.
    fn invocation(&mut self, invoked: &str, arguments: TokenStream) -> Result<(), String> {
        let mut given = arguments.into_iter();
        let literal = match (given.next(), given.next()) {
            (Some(TokenTree::Literal(literal)), None) => string_of(&literal.to_string()),
            _ => None,
        };
        match invoked {
            "include_str" | "include_bytes" => {
                let path = literal.ok_or_else(|| {
                    self.error(format!(
                        "the observer version cannot read which file {invoked}! compiles in: its name has to be written out, as plain text"
                    ))
                })?;
                // Beside the file that names it.
                self.included.push(self.file.parent().expect("a file is in a directory").join(path));
            }
            "include" => return Err(self.error("include! compiles code in from a file, which the observer version cannot follow".into())),
            "option_env" => return Err(self.error("option_env! takes a value from the environment, which the observer version cannot see".into())),
            // The version itself, which the build script sets from this hash.
            "env" if literal.as_deref() == Some("OBSERVER_VERSION") => {}
            "env" => return Err(self.error("env! takes a value from the environment, which the observer version cannot see".into())),
            _ => {}
        }
        Ok(())
    }
}

/// Whether an attribute with these tokens in its brackets gives a module's path: `path = ..`,
/// also as what a `cfg_attr` puts on, or one inside another.
fn gives_path(inside: &[TokenTree]) -> bool {
    match (name(inside.first()).as_deref(), inside.get(1)) {
        (Some("path"), next) => is_mark(next, '='),
        (Some("cfg_attr"), Some(TokenTree::Group(group))) => {
            let given: Vec<TokenTree> = group.stream().into_iter().collect();
            // After the condition come the attributes it puts on, between commas.
            given.split(|token| is_mark(Some(token), ',')).skip(1).any(gives_path)
        }
        _ => false,
    }
}

/// What a string literal without escapes says: `"a/b.csv"`. None for any other literal.
fn string_of(literal: &str) -> Option<String> {
    let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.contains('\\')).then(|| inner.to_owned())
}
