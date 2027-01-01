use std::{mem::{size_of, self}, sync::atomic::AtomicU64};
use std::sync::atomic::Ordering::*;

use super::*;

#[derive(PartialEq, Debug, Copy, Clone)]
pub enum HashFlag {
    Exact,
    UpperBound,
    LowerBound,
}

// Entry bit layout:
// 16 bits     Hash
// 16 bits     Score
// 8  bits     Depth
// 16 bits     Move
// 2  bits     Flag
// 6  bits     Generation

pub struct AtomicEntry {
    hash: AtomicU64,
    data: AtomicU64,
}

impl Default for AtomicEntry {
    fn default() -> Self {
        Self {
            hash: AtomicU64::new(0),
            data: AtomicU64::new(0),
        }
    }
}

impl AtomicEntry {
    /// Fails if hash does not match, and on race conditions
    fn load_valid(&self, hash: u64) -> Result<EntryData, ()> {
        let entry_hash = self.hash.load(Relaxed);
        let data = self.data.load(Relaxed);

        if hash != entry_hash ^ data {
            return Err(())
        }

        Ok(EntryData::new_from_data(entry_hash, data))
    }

    /// Does not handle race conditions!
    fn load_unsafe(&self) -> EntryData {
        let hash = self.hash.load(Relaxed);
        let data = self.data.load(Relaxed);

        EntryData::new_from_data(hash, data)
    }

    fn store(&self, data: EntryData) {
        let hash = data.hash;
        let data = data.compress();
        self.hash.store(hash ^ data , Relaxed);
        self.data.store(data, Relaxed);
    }
}

/// Transposition table entry
pub struct EntryData {
    pub hash: u64,
    pub score: i16,
    pub depth: u8,
    pub best_move: Move,
    pub flag: HashFlag,
    pub generation: u8,
}

impl EntryData {
    fn new_from_data(hash: u64, data: u64) -> Self {
        Self {
            hash,
            score: data as i16,
            depth: (data >> 32) as u8,
            best_move: Move::from((data >> 40) as u16),
            flag: unsafe { mem::transmute::<u8, HashFlag>(((data >> 56) & 0b11) as u8) },
            generation: (data >> 58) as u8,
        }
    }

    pub fn new(hash: u64, score: i16, depth: u8, best_move: Move, flag: HashFlag, generation: u8) -> Self {
        Self {
            hash,
            score,
            depth,
            best_move,
            flag,
            generation,
        }
    }

    pub fn compress(&self) -> u64 {
        ((self.score as u16) as u64)
        | (self.depth as u64) << 32
        | (self.best_move.data as u64) << 40
        | (self.flag as u64) << 56
        | (self.generation as u64) << 58
    }
}

/// The entry count is rounded down to a multiple of this
const ENTRY_ROUNDING: usize = 4;

pub struct TranspositionTable {
    table: Table,
}

/// The entries, 2 MB aligned and (on Linux) in huge pages where the system gives them: a probe
/// then rarely misses the TLB as well as the cache
struct Table {
    ptr: std::ptr::NonNull<AtomicEntry>,
    len: usize,
    layout: std::alloc::Layout,
}

// Safety: the entries are atomics; the table owns its memory
unsafe impl Send for Table {}
unsafe impl Sync for Table {}

const HUGE_PAGE: usize = 2 * 1024 * 1024;

#[cfg(target_os = "linux")]
extern "C" {
    fn madvise(addr: *mut std::ffi::c_void, len: usize, advice: i32) -> i32;
}

impl Table {
    fn new(len: usize) -> Self {
        let bytes = (len * size_of::<AtomicEntry>()).max(1).next_multiple_of(HUGE_PAGE);
        let layout = std::alloc::Layout::from_size_align(bytes, HUGE_PAGE).expect("hash table too large");
        // Safety: the layout has a non-zero size. Zeroed only after madvise, so that the pages
        // come as huge pages when first touched; all zeros is an empty entry.
        unsafe {
            let raw = std::alloc::alloc(layout);
            if raw.is_null() {
                std::alloc::handle_alloc_error(layout)
            }
            #[cfg(target_os = "linux")]
            madvise(raw as *mut std::ffi::c_void, bytes, 14 /* MADV_HUGEPAGE */);
            std::ptr::write_bytes(raw, 0, bytes);
            Self { ptr: std::ptr::NonNull::new_unchecked(raw as *mut AtomicEntry), len, layout }
        }
    }
}

impl std::ops::Deref for Table {
    type Target = [AtomicEntry];

    #[inline(always)]
    fn deref(&self) -> &[AtomicEntry] {
        // Safety: len entries were allocated and zeroed (valid atomics)
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // Safety: allocated in new with this layout
        unsafe { std::alloc::dealloc(self.ptr.as_ptr() as *mut u8, self.layout) }
    }
}

impl TranspositionTable {
    const BYTES_PR_MB: usize = 1024 * 1024;

    pub fn new(megabytes: usize) -> Self {
        let bytes = Self::BYTES_PR_MB * megabytes;

        let entry_count = (bytes / size_of::<AtomicEntry>()) / ENTRY_ROUNDING * ENTRY_ROUNDING;
        
        Self {
            table: Table::new(entry_count)
        }
    }

    /// Maps hash to [0, len) with a multiply-high instead of a slow modulo
    #[inline(always)]
    fn index(&self, hash: u64) -> usize {
        ((hash as u128 * self.table.len() as u128) >> 64) as usize
    }

    /// The entry for a hash (index() is always < len, so no bounds check)
    #[inline(always)]
    fn slot(&self, hash: u64) -> &AtomicEntry {
        let i = self.index(hash);
        debug_assert!(i < self.table.len());
        unsafe { self.table.get_unchecked(i) }
    }

    /// Starts loading the entry for a hash into the cache (right after a move is made: the child
    /// probes it only after some work, and most entries are not in the cache)
    #[inline(always)]
    pub fn prefetch(&self, hash: u64) {
        #[cfg(target_arch = "x86_64")]
        // Safety: prefetching has no effect on memory, and the address is within the table
        unsafe {
            use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
            _mm_prefetch::<_MM_HINT_T0>(self.slot(hash) as *const AtomicEntry as *const i8);
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = hash;
    }

    /// Probe the transposition table for a hash. Returns None if no entry is found.
    #[inline(always)]
    pub fn probe(&self, hash: u64, ply: u8) -> Option<EntryData> {
        let entry = self.slot(hash).load_valid(hash);

        match entry {
            Ok(mut entry) => {
                // Adjust mating scores here
                if entry.score < -MATE_BOUND {
                    entry.score += ply as i16
                } else if entry.score > MATE_BOUND {
                    entry.score -= ply as i16
                }

                Some(entry)
            },
            Err(_) => None,
        }
    }

    pub fn record(&self, hash: u64, best_move: Move, depth: u8, score: i16, flag: HashFlag, ply: u8, generation: u8) {
        // Adjust mating scores here before storing
        let score = if score < -MATE_BOUND {
            score - ply as i16
        } else if score > MATE_BOUND {
            score + ply as i16
        } else {
            score
        };

        let slot = self.slot(hash);

        // Always replace (4-entry buckets with depth/age replacement tested no better)
        let old = slot.load_unsafe();
        let old_hash = old.hash ^ old.compress();

        // Keep the old best move if we don't have one for the same position
        let best_move = if best_move == Move::NULL && old_hash == hash { old.best_move } else { best_move };

        slot.store(EntryData::new(hash, score, depth, best_move, flag, generation))
    }

    pub fn clear(&self) {
        for entry in self.table.iter() {
            entry.data.store(0, Relaxed);
            entry.hash.store(0, Relaxed);
        }
    }

    /// UCI hashfull: per mille of the first 1000 entries written in the current search
    /// (`generation`); entries of earlier searches count as free, as in Stockfish
    pub fn hashfull(&self, generation: u8) -> usize {
        let n = self.table.len().min(1000);
        let used = self.table[..n].iter().filter(|e| {
            let e = e.load_unsafe();
            e.hash != 0 && e.generation == generation
        }).count();
        used * 1000 / n.max(1)
    }

    /// Probes first 1000 buckets to estimate fill rate (0 = 0%, 1 = 100%)
    pub fn fill_rate(&self) -> f32 {
        let mut checked = 0;
        let mut found = 0;
        for entry in self.table.iter().take(1000) {
            let entry = entry.load_unsafe();
            if entry.hash != 0 {
                found += 1;
            }
            checked += 1;
        }

        return found as f32 / checked as f32;
    }
}