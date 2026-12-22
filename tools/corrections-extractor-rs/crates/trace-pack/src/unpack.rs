//! `trace-pack unpack`: submissions written back as files, a checkout that any tool reads.
//!
//! A run can be repeated into the same folder, to add submissions to it: a file that is there
//! with the same bytes is left as it is, and one with other bytes is an error. A file is never
//! replaced.

use crate::source::StoredSubmission;
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use std::collections::{BTreeSet, HashSet};
use std::io::ErrorKind;
use std::path::Path;

/// The submissions of `listing` whose id ([`StoredSubmission::submission_id`]) is one of `ids`.
/// Only the listing is read, so for packs no frame is. An id that no submission has is an
/// error that names it: whoever asked for it must not get fewer files than they asked for.
pub fn with_ids(listing: Vec<StoredSubmission>, ids: &BTreeSet<String>) -> Result<Vec<StoredSubmission>> {
    let chosen: Vec<StoredSubmission> = listing.into_iter().filter(|stored| ids.contains(stored.submission_id().as_ref())).collect();
    let found: HashSet<_> = chosen.iter().map(StoredSubmission::submission_id).collect();
    let missing: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !found.contains(*id)).collect();
    if !missing.is_empty() {
        bail!(
            "{} of the {} ids asked for are in no submission: {}",
            missing.len(),
            ids.len(),
            missing.join(" ")
        );
    }
    Ok(chosen)
}

/// What [`write_files`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Unpacked {
    pub written: usize,
    pub written_bytes: u64,
    /// Files that were there already with the bytes they would have been written with.
    pub already_there: usize,
}

/// Writes each submission to `out/<key>`, as [`StoredSubmission::file_bytes`] gives it. A file
/// that is there already is left as it is when it holds those bytes, and is an error otherwise.
pub fn write_files(submissions: &[StoredSubmission], out: &Path) -> Result<Unpacked> {
    let written = submissions
        .par_iter()
        .map(|submission| -> Result<Option<u64>> {
            let file = submission.file_bytes().map_err(anyhow::Error::msg)?;
            let path = out.join(&submission.key);
            let new = write_once(&path, &file).with_context(|| format!("writing {}", path.display()))?;
            Ok(new.then_some(file.len() as u64))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut unpacked = Unpacked::default();
    for bytes in written {
        match bytes {
            Some(bytes) => {
                unpacked.written += 1;
                unpacked.written_bytes += bytes;
            }
            None => unpacked.already_there += 1,
        }
    }
    Ok(unpacked)
}

/// Writes `bytes` to `path`, or leaves the file there when it holds them already. Returns
/// whether it wrote.
///
/// The file is written under another name and then linked into place. A run that was stopped
/// therefore leaves no file half-written under its own name, which would fail the next run as
/// a file with other bytes, only a `.part` file that no reader takes for a submission. Linking
/// never replaces a file that another run wrote meanwhile: that one is checked as any other.
fn write_once(path: &Path, bytes: &[u8]) -> Result<bool> {
    if holds(path, bytes)? {
        return Ok(false);
    }
    let directory = path.parent().context("a key names a file")?;
    std::fs::create_dir_all(directory)?;
    // The process id keeps two runs into the same folder from writing one unfinished file.
    let name = path.file_name().context("a key names a file")?.to_string_lossy();
    let unfinished = directory.join(format!("{name}.{}.part", std::process::id()));
    let linked = std::fs::write(&unfinished, bytes).and_then(|()| std::fs::hard_link(&unfinished, path));
    let removed = std::fs::remove_file(&unfinished);
    if let Err(error) = linked {
        if error.kind() != ErrorKind::AlreadyExists || !holds(path, bytes)? {
            return Err(error.into());
        }
        removed?;
        return Ok(false);
    }
    removed?;
    Ok(true)
}

/// Whether the file at `path` holds `bytes`: false when there is none, an error when it holds
/// other bytes.
fn holds(path: &Path, bytes: &[u8]) -> Result<bool> {
    match std::fs::read(path) {
        Ok(there) if there == bytes => Ok(true),
        Ok(_) => bail!("a file with other bytes is there already, and unpack never replaces a file"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::{export_string, options, pack_of, trace};
    use crate::source::list;
    use crate::source::tests::Scratchpad;
    use std::path::PathBuf;

    /// A submission file whose `id` is `id`, or that has none.
    fn file_with_id(id: Option<&str>) -> Vec<u8> {
        let id = id.map(|id| format!(r#""id": "{id}", "#)).unwrap_or_default();
        let export = export_string(&trace(1.25));
        format!(r#"{{{id}"contributor_id": "c0ffee", "received_at": "2026-11-08T18:00:00Z", "export_string": "{export}"}}"#).into_bytes()
    }

    /// Four submissions in one pack, in the order received. `ab` is a prefix of `abc`; the third
    /// names another id in its file than in its name, and the fourth names none in its file.
    fn one_pack(scratch: &Scratchpad) -> (PathBuf, Vec<(&'static str, Vec<u8>)>) {
        let files = vec![
            ("2026-11/2026-11-08_180000Z_ab.json", file_with_id(Some("ab"))),
            ("2026-11/2026-11-08_180100Z_abc.json", file_with_id(Some("abc"))),
            ("2026-11/2026-11-08_180200Z_name.json", file_with_id(Some("in-file"))),
            ("2026-11/2026-11-08_180300Z_unnamed.json", file_with_id(None)),
        ];
        let (pack, _) = pack_of(&files, &options());
        scratch.write("packed/packs/2026/11/08/18-x.pack", &pack);
        (scratch.0.join("packed"), files)
    }

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn keys(listing: &[StoredSubmission]) -> Vec<&str> {
        listing.iter().map(|stored| stored.key.as_str()).collect()
    }

    /// Every file under `directory`, as paths relative to it.
    fn files_under(directory: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut pending = vec![directory.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push(path.strip_prefix(directory).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn the_ids_asked_for_choose_their_submissions_of_a_pack_and_no_neighbour() {
        let scratch = Scratchpad::new("unpack-ids");
        let (packed, files) = one_pack(&scratch);

        let chosen = with_ids(list(&packed).unwrap(), &ids(&["ab", "unnamed"])).unwrap();

        // Newest first, as listed. Not `abc`, which `ab` begins, nor the frames in between.
        assert_eq!(keys(&chosen), [files[3].0, files[0].0]);
    }

    /// The id the extractors read: the file's `id`, else the one in its name. The relations'
    /// episode index holds that one.
    #[test]
    fn a_submission_is_chosen_by_the_id_in_its_file_before_the_one_in_its_name() {
        let scratch = Scratchpad::new("unpack-id-in-file");
        let (packed, files) = one_pack(&scratch);

        let chosen = with_ids(list(&packed).unwrap(), &ids(&["in-file"])).unwrap();
        assert_eq!(keys(&chosen), [files[2].0]);

        let error = with_ids(list(&packed).unwrap(), &ids(&["name"])).unwrap_err().to_string();
        assert!(error.contains(": name"), "{error}");
    }

    #[test]
    fn ids_in_no_submission_are_an_error_that_names_each() {
        let scratch = Scratchpad::new("unpack-missing");
        let (packed, _) = one_pack(&scratch);

        let error = with_ids(list(&packed).unwrap(), &ids(&["abc", "gone", "lost"])).unwrap_err().to_string();

        assert_eq!(error, "2 of the 3 ids asked for are in no submission: gone lost");
    }

    #[test]
    fn a_run_repeated_into_its_folder_writes_only_what_is_new_and_never_replaces_a_file() {
        let scratch = Scratchpad::new("unpack-again");
        let (packed, files) = one_pack(&scratch);
        let listing = list(&packed).unwrap();
        let out = scratch.0.join("out/submissions");

        let first = write_files(&with_ids(listing.clone(), &ids(&["abc"])).unwrap(), &out).unwrap();
        let again = write_files(&with_ids(listing.clone(), &ids(&["ab", "abc"])).unwrap(), &out).unwrap();

        let abc_bytes = files[1].1.len() as u64;
        assert_eq!(
            first,
            Unpacked {
                written: 1,
                written_bytes: abc_bytes,
                already_there: 0
            }
        );
        assert_eq!(again.written, 1);
        assert_eq!(again.already_there, 1);
        // Exactly the files asked for, each its submission: nothing unfinished is left behind.
        assert_eq!(files_under(&out), [files[0].0, files[1].0]);
        assert_eq!(std::fs::read(out.join(files[0].0)).unwrap(), files[0].1);

        // A file with other bytes stays as it is, and the run fails naming it.
        let changed = out.join(files[1].0);
        std::fs::write(&changed, b"edited").unwrap();
        let error = format!("{:#}", write_files(&listing, &out).unwrap_err());
        assert!(error.contains(files[1].0) && error.contains("other bytes"), "{error}");
        assert_eq!(std::fs::read(&changed).unwrap(), b"edited");
    }
}
