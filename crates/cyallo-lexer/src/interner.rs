//! A thread-safe, sharded string interner. Keywords are seeded at fixed
//! symbols `0..KEYWORD_COUNT`, so "is this a keyword" is one comparison.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::syntax::{KEYWORD_COUNT, KEYWORDS};

/// A small integer standing for one distinct name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Symbol(pub u32);

impl Symbol {
    /// True if this is one of the seeded keywords.
    pub fn is_keyword(self) -> bool {
        self.0 < KEYWORD_COUNT
    }
}

/// Bits of a symbol that name its shard.
const SHARD_BITS: u32 = 4;

/// Number of independent locks.
const SHARD_COUNT: usize = 1 << SHARD_BITS;

/// FNV-1a offset basis (64 bit).
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a prime (64 bit).
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Picks the shard for a name. FNV-1a is tiny and needs no dependency;
/// the `HashMap` inside the shard hashes again with its own hasher.
fn shard_of(name: &str) -> usize {
    let mut hash = FNV_OFFSET;
    for &byte in name.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    // The modulo keeps the value below `SHARD_COUNT`.
    (hash % SHARD_COUNT as u64) as usize
}

/// Interning failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternError {
    /// All symbol numbers of the shard are used.
    TooManySymbols,
}

impl fmt::Display for InternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManySymbols => f.write_str("too many distinct symbols"),
        }
    }
}

impl std::error::Error for InternError {}

/// One lock's worth of names.
#[derive(Default)]
struct Shard {
    /// Name to symbol. Includes the keywords that hash to this shard.
    map: HashMap<Arc<str>, Symbol>,
    /// Non-keyword names, indexed by the shard-local number.
    names: Vec<Arc<str>>,
}

/// The interner. Share it by reference between threads.
pub struct Interner {
    shards: [Mutex<Shard>; SHARD_COUNT],
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    /// Creates an interner with every keyword at its fixed symbol.
    pub fn new() -> Self {
        let interner = Self {
            shards: std::array::from_fn(|_| Mutex::new(Shard::default())),
        };
        for (number, &(name, _)) in (0..).zip(KEYWORDS) {
            let mut shard = interner.lock(shard_of(name));
            shard.map.insert(Arc::from(name), Symbol(number));
        }
        interner
    }

    /// Locks a shard. A poisoned lock is still usable: an insert cannot
    /// leave the maps half-updated in a way a reader would misread.
    fn lock(&self, shard: usize) -> MutexGuard<'_, Shard> {
        self.shards[shard]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the symbol for `name`, adding it if new.
    ///
    /// A non-keyword symbol is `KEYWORD_COUNT + (local << SHARD_BITS | shard)`,
    /// so the shard is known from the symbol alone, and no global counter
    /// is needed.
    pub fn intern(&self, name: &str) -> Result<Symbol, InternError> {
        let shard_index = shard_of(name);
        let mut shard = self.lock(shard_index);
        if let Some(&symbol) = shard.map.get(name) {
            return Ok(symbol);
        }
        let local = u32::try_from(shard.names.len()).map_err(|_| InternError::TooManySymbols)?;
        let number = local
            .checked_mul(SHARD_COUNT as u32)
            .and_then(|n| n.checked_add(shard_index as u32))
            .and_then(|n| n.checked_add(KEYWORD_COUNT))
            .ok_or(InternError::TooManySymbols)?;
        let symbol = Symbol(number);
        let stored: Arc<str> = Arc::from(name);
        shard.names.push(Arc::clone(&stored));
        shard.map.insert(stored, symbol);
        Ok(symbol)
    }

    /// The name of a symbol, or `None` if it was not made by this interner.
    pub fn resolve(&self, symbol: Symbol) -> Option<Arc<str>> {
        if symbol.is_keyword() {
            let (name, _) = KEYWORDS.get(symbol.0 as usize)?;
            return Some(Arc::from(*name));
        }
        let rest = symbol.0 - KEYWORD_COUNT;
        let shard_index = (rest as usize) % SHARD_COUNT;
        let local = (rest >> SHARD_BITS) as usize;
        self.lock(shard_index).names.get(local).cloned()
    }
}
