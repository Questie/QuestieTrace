//! Puts every quest row in table-key order with bounded memory: an external merge sort.
//!
//! Rows arrive grouped by session, but the quest table is clustered by quest. Holding them all to
//! sort would take about 4 GB on the archive of December 2026 and grow with it, and partitioning
//! by quest range does not bound memory either: quests 0-511 alone hold a fifth of all rows.
//! Instead, rows collect in a buffer of a fixed size; each full buffer is sorted and written to a
//! run file of fixed-size records on a thread of its own, while the next buffer fills, and the runs
//! are merged at the end. Memory is at most two buffers (one filling, one being written) plus a
//! read buffer per run, however the rows are spread.

use super::rows::{QuestRow, ROW_BYTES};
use anyhow::{anyhow, bail, Context, Result};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

const RUN_BUFFER_BYTES: usize = 1 << 16;

pub struct RowSorter {
    dir: PathBuf,
    buffer: Vec<QuestRow>,
    capacity: usize,
    runs: Vec<PathBuf>,
    /// The previous full buffer, being sorted and written; never more than one.
    spilling: Option<JoinHandle<Result<()>>>,
}

impl RowSorter {
    /// A sorter holding at most `buffer_bytes` of rows in memory, spilling runs into `dir`. A run
    /// that was killed leaves its files in `dir`; they are removed first, as ingest's own spill
    /// directories are, so they can neither be read nor keep `dir` from being removed at the end.
    pub fn create(dir: &Path, buffer_bytes: usize) -> Result<RowSorter> {
        if dir.exists() {
            fs::remove_dir_all(dir).with_context(|| format!("removing the leftover {}", dir.display()))?;
        }
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let capacity = (buffer_bytes / std::mem::size_of::<QuestRow>()).max(1);
        Ok(RowSorter {
            dir: dir.to_path_buf(),
            buffer: Vec::with_capacity(capacity.min(1 << 20)),
            capacity,
            runs: Vec::new(),
            spilling: None,
        })
    }

    pub fn push(&mut self, row: QuestRow) -> Result<()> {
        self.buffer.push(row);
        if self.buffer.len() >= self.capacity {
            self.spill()?;
        }
        Ok(())
    }

    /// Hands the full buffer to a thread that sorts and writes it, after the previous one is done,
    /// so pushing goes on meanwhile and at most two buffers exist.
    fn spill(&mut self) -> Result<()> {
        self.wait_for_spill()?;
        let full = std::mem::replace(&mut self.buffer, Vec::with_capacity(self.capacity.min(1 << 20)));
        let path = self.dir.join(format!("run-{:05}.bin", self.runs.len()));
        self.runs.push(path.clone());
        let thread = std::thread::Builder::new()
            .name("episode-index-sort".into())
            .spawn(move || write_run(full, &path))
            .context("starting a sort run")?;
        self.spilling = Some(thread);
        Ok(())
    }

    fn wait_for_spill(&mut self) -> Result<()> {
        match self.spilling.take() {
            None => Ok(()),
            Some(thread) => thread.join().map_err(|_| anyhow!("writing a sort run panicked"))?,
        }
    }

    /// Calls `each` with every row pushed, in order, then removes the run files and `dir`.
    pub fn for_each_sorted(mut self, mut each: impl FnMut(QuestRow) -> Result<()>) -> Result<SortStats> {
        if self.runs.is_empty() {
            // Everything fit in one buffer: no file needed.
            self.buffer.sort_unstable();
            for &row in &self.buffer {
                each(row)?;
            }
        } else {
            if !self.buffer.is_empty() {
                self.spill()?;
            }
            self.wait_for_spill()?;
            self.buffer = Vec::new();
            merge_runs(&self.runs, &mut each)?;
            for run in &self.runs {
                fs::remove_file(run).with_context(|| format!("removing {}", run.display()))?;
            }
        }
        let stats = SortStats { runs: self.runs.len() };
        fs::remove_dir(&self.dir).with_context(|| format!("removing {}", self.dir.display()))?;
        Ok(stats)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortStats {
    /// Run files written; 0 when every row fit in memory.
    pub runs: usize,
}

fn write_run(mut rows: Vec<QuestRow>, path: &Path) -> Result<()> {
    rows.sort_unstable();
    let write = || -> Result<()> {
        let mut out = BufWriter::with_capacity(RUN_BUFFER_BYTES, File::create(path)?);
        for row in &rows {
            out.write_all(&row.to_bytes())?;
        }
        out.flush()?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}

fn read_row(reader: &mut BufReader<File>) -> Result<Option<QuestRow>> {
    let mut bytes = [0; ROW_BYTES];
    match reader.read_exact(&mut bytes) {
        Ok(()) => Ok(Some(QuestRow::from_bytes(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A k-way merge: the smallest head of all runs, one row at a time.
fn merge_runs(runs: &[PathBuf], each: &mut impl FnMut(QuestRow) -> Result<()>) -> Result<()> {
    let mut readers = Vec::with_capacity(runs.len());
    let mut heads = BinaryHeap::with_capacity(runs.len());
    for (index, run) in runs.iter().enumerate() {
        let file = File::open(run).with_context(|| format!("opening {}", run.display()))?;
        // A partial row at the end would otherwise read as the end of the run, dropping it silently.
        let length = file.metadata().with_context(|| format!("reading {}", run.display()))?.len();
        if length % ROW_BYTES as u64 != 0 {
            bail!("{} holds {length} bytes, not whole {ROW_BYTES}-byte rows", run.display());
        }
        let mut reader = BufReader::with_capacity(RUN_BUFFER_BYTES, file);
        if let Some(row) = read_row(&mut reader)? {
            heads.push(Reverse((row, index)));
        }
        readers.push(reader);
    }
    while let Some(Reverse((row, index))) = heads.pop() {
        each(row)?;
        if let Some(next) = read_row(&mut readers[index]).with_context(|| format!("reading {}", runs[index].display()))? {
            heads.push(Reverse((next, index)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::rows::Stage;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("index-sort-{name}-{}", std::process::id()))
    }

    /// Rows in a scrambled but reproducible order, with repeated quests as real data has.
    fn rows(count: u32) -> Vec<QuestRow> {
        (0..count)
            .map(|n| {
                let mixed = n.wrapping_mul(2_654_435_761);
                QuestRow {
                    quest_id: mixed % 97,
                    stage: Stage::ALL[(mixed % 11) as usize],
                    sid: n,
                    giver_kind: (mixed % 4) as u8,
                    giver_id: mixed % 13,
                    first_ms: (mixed as i32) >> 3,
                }
            })
            .collect()
    }

    fn sorted_through(buffer_rows: usize, input: &[QuestRow], name: &str) -> (Vec<QuestRow>, SortStats) {
        let dir = scratch(name);
        let mut sorter = RowSorter::create(&dir, buffer_rows * std::mem::size_of::<QuestRow>()).unwrap();
        for &row in input {
            sorter.push(row).unwrap();
        }
        let mut output = Vec::new();
        let stats = sorter
            .for_each_sorted(|row| {
                output.push(row);
                Ok(())
            })
            .unwrap();
        assert!(!dir.exists(), "the sorter removes its files");
        (output, stats)
    }

    #[test]
    fn a_small_buffer_spills_many_runs_and_the_merge_gives_every_row_once_in_order() {
        let input = rows(10_000);
        let mut expected = input.clone();
        expected.sort();
        let (output, stats) = sorted_through(137, &input, "many-runs");
        assert_eq!(stats.runs, 73, "10,000 rows in buffers of 137");
        assert_eq!(output, expected);
    }

    #[test]
    fn rows_that_fit_in_the_buffer_are_sorted_without_files() {
        let input = rows(500);
        let mut expected = input.clone();
        expected.sort();
        let (output, stats) = sorted_through(1_000, &input, "in-memory");
        assert_eq!(stats.runs, 0);
        assert_eq!(output, expected);
    }

    #[test]
    fn runs_left_by_a_killed_run_are_neither_read_nor_left_behind() {
        let dir = scratch("leftover");
        fs::create_dir_all(&dir).unwrap();
        // A killed run's files: one where this run writes its first run, one beyond its last.
        fs::write(dir.join("run-00000.bin"), [0xff; ROW_BYTES * 3]).unwrap();
        fs::write(dir.join("run-00099.bin"), [0xff; ROW_BYTES]).unwrap();
        let input = rows(250);
        let mut expected = input.clone();
        expected.sort();
        let (output, stats) = sorted_through(100, &input, "leftover");
        assert_eq!(stats.runs, 3);
        assert_eq!(output, expected);
    }

    #[test]
    fn a_run_file_cut_short_fails_the_merge_instead_of_losing_rows() {
        let dir = scratch("truncated");
        fs::create_dir_all(&dir).unwrap();
        let whole = dir.join("run-00000.bin");
        let cut = dir.join("run-00001.bin");
        let rows = rows(4);
        fs::write(&whole, rows.iter().flat_map(|row| row.to_bytes()).collect::<Vec<u8>>()).unwrap();
        // One row and half of the next: a disk that filled up mid-write.
        fs::write(&cut, rows[0].to_bytes().iter().chain(&rows[1].to_bytes()[..9]).copied().collect::<Vec<u8>>()).unwrap();
        let mut merged = 0;
        let error = merge_runs(&[whole, cut], &mut |_| {
            merged += 1;
            Ok(())
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("not whole 18-byte rows"), "{error:#}");
        assert_eq!(merged, 0, "nothing is merged from a damaged run");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_buffer_filled_exactly_leaves_no_empty_run() {
        let input = rows(300);
        let (output, stats) = sorted_through(100, &input, "exact");
        assert_eq!(stats.runs, 3);
        assert_eq!(output.len(), 300);
    }
}
