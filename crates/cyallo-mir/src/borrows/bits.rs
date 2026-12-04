//! A fixed-size set of small numbers: points, locals or loans.

/// How many numbers one word holds.
const WORD: usize = u64::BITS as usize;

/// A set of numbers below a fixed bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BitSet(Vec<u64>);

impl BitSet {
    /// An empty set of numbers below `len`.
    pub fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(WORD)])
    }

    pub fn contains(&self, i: usize) -> bool {
        self.0[i / WORD] & (1 << (i % WORD)) != 0
    }

    /// Adds `i`; true if it wasn't there.
    pub fn insert(&mut self, i: usize) -> bool {
        let word = &mut self.0[i / WORD];
        let before = *word;
        *word |= 1 << (i % WORD);
        *word != before
    }

    pub fn remove(&mut self, i: usize) {
        self.0[i / WORD] &= !(1 << (i % WORD));
    }

    /// Adds every number below the bound `len`.
    pub fn fill(&mut self, len: usize) {
        for i in 0..len {
            self.insert(i);
        }
    }

    /// Adds `other`; true if anything changed.
    pub fn union(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            let next = *a | *b;
            changed |= next != *a;
            *a = next;
        }
        changed
    }

    /// Every number in the set, in order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &bits)| {
            (0..WORD)
                .filter(move |b| bits & (1 << b) != 0)
                .map(move |b| w * WORD + b)
        })
    }
}
