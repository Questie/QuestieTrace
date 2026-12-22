//! The views of one quest a candidate survived in. Views are numbered in the order they are
//! folded and added in that order, so a set only ever grows at its end.
//!
//! A candidate is kept only while it can stay alive or join an OR group, so most of them survived
//! in a large share of the views: Forever's faction and race copies in about half, the rest in
//! nearly all. On the archive of December 1 that was 416 million view numbers across 594k
//! candidates. A set therefore starts as a list of the view numbers and turns into one bit per
//! view since its first once that is smaller (more than one view in 32), and back into a list if
//! it thins out below one view in 64.

/// Sets this small stay lists however dense: a word of bits saves nothing on them.
const MIN_FOR_BITS: u64 = 8;

/// A set of view numbers, added in ascending order.
#[derive(Clone, Debug)]
pub struct ViewSet {
    len: u32,
    last: Option<u32>,
    views: Views,
}

#[derive(Clone, Debug)]
enum Views {
    /// The views, ascending.
    List(Vec<u32>),
    /// Bit `i` stands for view `first + i`.
    Bits { first: u32, words: Vec<u64> },
}

impl Default for ViewSet {
    fn default() -> Self {
        ViewSet {
            len: 0,
            last: None,
            views: Views::List(Vec::new()),
        }
    }
}

impl ViewSet {
    /// Adds `view`, which must come after every view in the set.
    pub fn push(&mut self, view: u32) {
        assert!(self.last.is_none_or(|last| view > last), "views are added in ascending order");
        self.len += 1;
        self.last = Some(view);
        let len = u64::from(self.len);
        match &mut self.views {
            Views::List(list) => {
                list.push(view);
                let first = list[0];
                // One bit per view since the first takes less than 32 bits per view listed.
                if len >= MIN_FOR_BITS && u64::from(view - first) + 1 < 32 * len {
                    let mut words = Vec::new();
                    for &listed in list.iter() {
                        set_bit(&mut words, listed - first);
                    }
                    self.views = Views::Bits { first, words };
                }
            }
            Views::Bits { first, words } => {
                set_bit(words, view - *first);
                if u64::from(view - *first) + 1 > 64 * len {
                    self.views = Views::List(set_bits(*first, words).collect());
                }
            }
        }
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    /// The last view added, if any.
    pub fn last(&self) -> Option<u32> {
        self.last
    }

    /// The views, ascending.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let (list, bits) = match &self.views {
            Views::List(list) => (Some(list.iter().copied()), None),
            Views::Bits { first, words } => (None, Some(set_bits(*first, words))),
        };
        list.into_iter().flatten().chain(bits.into_iter().flatten())
    }
}

fn set_bit(words: &mut Vec<u64>, bit: u32) {
    let word = (bit / 64) as usize;
    if word >= words.len() {
        words.resize(word + 1, 0);
    }
    words[word] |= 1 << (bit % 64);
}

/// The views whose bits are set, ascending.
fn set_bits(first: u32, words: &[u64]) -> impl Iterator<Item = u32> + '_ {
    words.iter().enumerate().flat_map(move |(index, &word)| {
        let base = first + 64 * index as u32;
        let mut rest = word;
        std::iter::from_fn(move || {
            (rest != 0).then(|| {
                let bit = rest.trailing_zeros();
                rest &= rest - 1;
                base + bit
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic ascending views, with a chance of `share` in 1000 that each one is in.
    fn views(share: u64, count: u32, seed: u64) -> Vec<u32> {
        let mut state = seed;
        (0..count)
            .filter(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) % 1000 < share
            })
            .collect()
    }

    #[test]
    fn a_set_gives_back_what_was_added_however_dense() {
        for (share, seed) in [(1, 1), (20, 2), (31, 3), (40, 4), (500, 5), (990, 6), (1000, 7)] {
            let added = views(share, 20_000, seed);
            let mut set = ViewSet::default();
            for &view in &added {
                set.push(view);
            }
            assert_eq!(set.iter().collect::<Vec<_>>(), added, "{share} in 1000");
            assert_eq!(set.len() as usize, added.len());
            assert_eq!(set.last(), added.last().copied());
        }
    }

    #[test]
    fn dense_sets_take_bits_and_sparse_ones_stay_lists() {
        let mut dense = ViewSet::default();
        for view in 1000..1100 {
            dense.push(view);
        }
        assert!(matches!(dense.views, Views::Bits { first: 1000, ref words } if words.len() == 2));
        let mut sparse = ViewSet::default();
        for view in (0..10_000).step_by(100) {
            sparse.push(view);
        }
        assert!(matches!(sparse.views, Views::List(_)));
    }

    #[test]
    fn a_set_that_thins_out_turns_back_into_a_list_and_keeps_its_views() {
        let mut set = ViewSet::default();
        let mut added: Vec<u32> = (0..10).collect();
        added.extend((1..50).map(|step| 10 + step * 1000));
        for &view in &added {
            set.push(view);
        }
        assert!(matches!(set.views, Views::List(_)));
        assert_eq!(set.iter().collect::<Vec<_>>(), added);
    }

    #[test]
    #[should_panic(expected = "ascending")]
    fn a_view_out_of_order_is_refused() {
        let mut set = ViewSet::default();
        set.push(5);
        set.push(5);
    }
}
