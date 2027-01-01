//! Neural network evaluation (NNUE): (768 x king buckets -> HIDDEN) x 2 perspectives -> 1, SCReLU,
//! with up to [`MAX_BUCKETS`] output buckets (separate output weights by piece count).
//!
//! The network is trained by the `trainer` crate on self-play data from `cadabra datagen`. Input
//! features are one-hot (piece, square) seen from one side: own pieces first, squares mirrored
//! vertically for black. Networks with king buckets (format v3) also have one set of input
//! weights per bucket of the perspective's own king square, and mirror the board horizontally
//! when that king is on files e-h; the king's bucket and side form the perspective's [`Key`].
//!
//! Each perspective's hidden layer (the accumulator) is kept per ply and updated incrementally: a
//! move only records which features it adds and removes ([`Delta`]), and the update is applied when
//! a position is evaluated (most nodes are, but not those cut off before their static
//! evaluation). A king move that changes its own perspective's key makes that perspective's
//! accumulator be computed anew instead: from the cached accumulator of the last position seen with
//! that key ([`CacheEntry`], a "Finny table"), adding and removing the pieces that differ.
//!
//! The default network is embedded in the binary ([`DEFAULT_NETWORK`]); the EvalFile option can
//! load another one, or select the handcrafted evaluation.

use std::{alloc::{alloc_zeroed, Layout}, path::Path, sync::{Arc, LazyLock, RwLock}};

use super::*;

/// Hidden layer size per perspective (fixed at compile time; the network file must match)
pub const HIDDEN: usize = 512;
const INPUTS: usize = 768;
/// Most king buckets a network file may have
pub const MAX_KING_BUCKETS: usize = 32;
/// Quantisation of the feature transformer (and the clamp range of SCReLU)
const QA: i32 = 255;
/// Quantisation of the output weights
const QB: i32 = 64;
/// Network output units to centipawns
const SCALE: i64 = 400;
const _: () = assert!(HIDDEN % 64 == 0);
/// File formats: v1 without output buckets, v2 with, v3 with output and king buckets
const MAGIC: &[u8; 8] = b"CDBNNUE1";
const MAGIC2: &[u8; 8] = b"CDBNNUE2";
const MAGIC3: &[u8; 8] = b"CDBNNUE3";
/// Most output buckets a network file may have
pub const MAX_BUCKETS: usize = 8;
/// Accumulator stack entries: one per ply (children of ply MAX_DEPTH - 1 are at ply MAX_DEPTH)
const STACK: usize = MAX_DEPTH as usize + 1;

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Vector(pub [i16; HIDDEN]);

/// Which input weights a perspective uses: the first row of its king bucket, and the horizontal
/// mirroring of squares (7 when its king is on files e-h, else 0)
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Key {
    base: u16,
    flip: u8,
}

/// Quantised network weights
#[repr(C)]
pub struct Network {
    /// Feature transformer, one row per input feature (INPUTS rows per king bucket)
    w1: Vec<Vector>,
    b1: Vector,
    /// Output weights per bucket: side to move's half, then the other side's
    w2: [[Vector; 2]; MAX_BUCKETS],
    b2: [i32; MAX_BUCKETS],
    /// Output bucket by piece count (0-32)
    bucket_of: [u8; 33],
    /// Key by the perspective's own king square, seen from that perspective (rank 1 = squares 56-63)
    key_of: [Key; 64],
    /// Win/draw/loss model fitted for this network (trainer `wdl`): a(m) and b(m) cubic in the
    /// material m/58, coefficients a3 a2 a1 a0 b3 b2 b1 b0. None: the file has no model
    wdl: Option<[f32; 8]>,
}

/// Tag of the win/draw/loss model that may follow a network's weights (then 8 x f32)
const WDL_TAG: &[u8; 4] = b"WDL1";

/// UCI_ShowWDL: print "wdl W D L" after the score in info lines
static SHOW_WDL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn nnue_show_wdl() -> bool {
    SHOW_WDL.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_show_wdl(on: bool) {
    SHOW_WDL.store(on, std::sync::atomic::Ordering::Relaxed)
}

/// " wdl W D L" (per mille, side to move) for a search score in `pos`, when UCI_ShowWDL is on and
/// the network has a model; mates and tablebase results are certain. Otherwise "".
pub fn wdl_str(score: i16, pos: &Position) -> String {
    if !SHOW_WDL.load(std::sync::atomic::Ordering::Relaxed) {
        return String::new()
    }
    if score.abs() >= TB_WIN_BOUND {
        return if score > 0 { " wdl 1000 0 0".into() } else { " wdl 0 0 1000".into() }
    }
    let Some(c) = current_network().and_then(|n| n.wdl) else { return String::new() };
    use PieceType::*;
    let count = |p| (pos.bb(Color::White, p).pop_count() + pos.bb(Color::Black, p).pop_count()) as i32;
    let material = count(Pawn) + 3 * (count(Knight) + count(Bishop)) + 5 * count(Rook) + 9 * count(Queen);
    let t = material.clamp(17, 78) as f64 / 58.0;
    let c = c.map(|v| v as f64);
    let a = ((c[0] * t + c[1]) * t + c[2]) * t + c[3];
    let b = (((c[4] * t + c[5]) * t + c[6]) * t + c[7]).max(1.0);
    let x = score as f64;
    let w = (1000.0 / (1.0 + ((a - x) / b).exp())).round() as i32;
    let l = (1000.0 / (1.0 + ((a + x) / b).exp())).round() as i32;
    format!(" wdl {w} {} {l}", 1000 - w - l)
}

/// Output bucket of a position with `pieces` pieces (kings included) for a network with `buckets`
/// buckets (the trainer uses the same formula)
pub const fn output_bucket(pieces: usize, buckets: usize) -> usize {
    let b = pieces.saturating_sub(2) / 32usize.div_ceil(buckets);
    if b < buckets { b } else { buckets - 1 }
}

/// File name of the embedded default network (in engine/nets/)
pub const DEFAULT_NETWORK: &str = "gen2-512-ob8.nnue";
static DEFAULT_BYTES: &[u8] = include_bytes!("../../../nets/gen2-512-ob8.nnue");

/// The embedded default network, parsed on first use
pub fn default_network() -> Arc<Network> {
    static NET: LazyLock<Arc<Network>> = LazyLock::new(|| {
        Network::from_bytes(DEFAULT_BYTES).expect("embedded network does not match this build")
    });
    NET.clone()
}

/// The network used by new searches (none: the handcrafted evaluation)
static NETWORK: LazyLock<RwLock<Option<Arc<Network>>>> = LazyLock::new(|| RwLock::new(Some(default_network())));

pub fn set_network(net: Option<Arc<Network>>) {
    *NETWORK.write().unwrap() = net;
}

pub fn current_network() -> Option<Arc<Network>> {
    NETWORK.read().unwrap().clone()
}

impl Network {
    /// Parses the trainer's quantised format, little endian: magic, hidden size (u32), in v2 and v3
    /// the number of output buckets (u32), in v3 the number of king buckets (u32) and the king
    /// bucket of each own king square (64 bytes, seen from the perspective, rank 1 = squares
    /// 56-63), then w1 (i16 x king buckets*INPUTS*H), b1 (i16 x H), w2 (i16 x buckets*2H), b2 (i32
    /// x buckets)
    pub fn from_bytes(b: &[u8]) -> Result<Arc<Self>, String> {
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
        let version = match b.get(0..8) {
            Some(m) if m == MAGIC => 1,
            Some(m) if m == MAGIC2 => 2,
            Some(m) if m == MAGIC3 => 3,
            _ => return Err("not a Cadabra network file".into()),
        };
        let header = [12, 16, 84][version - 1];
        if b.len() < header {
            return Err("network file has the wrong size".into())
        }
        let hidden = u32_at(8);
        if hidden != HIDDEN {
            return Err(format!("network has hidden size {hidden}, this build expects {HIDDEN}"))
        }
        let buckets = if version >= 2 { u32_at(12) } else { 1 };
        if buckets == 0 || buckets > MAX_BUCKETS {
            return Err(format!("network has {buckets} output buckets, at most {MAX_BUCKETS} are supported"))
        }
        let (kings, map) = if version == 3 { (u32_at(16), &b[20..84]) } else { (1, &[0u8; 64][..]) };
        if kings == 0 || kings > MAX_KING_BUCKETS || map.iter().any(|&k| k as usize >= kings) {
            return Err(format!("network has a bad king bucket layout ({kings} buckets)"))
        }
        let n = kings * INPUTS * HIDDEN + HIDDEN + buckets * 2 * HIDDEN;
        let body = header + 2 * n + 4 * buckets;
        // Optionally followed by the win/draw/loss model
        let wdl = if b.len() == body {
            None
        } else if b.len() == body + 36 && &b[body..body + 4] == WDL_TAG {
            let mut c = [0f32; 8];
            for (i, v) in c.iter_mut().enumerate() {
                *v = f32::from_le_bytes(b[body + 4 + 4 * i..body + 8 + 4 * i].try_into().unwrap());
            }
            Some(c)
        } else {
            return Err("network file has the wrong size".into())
        };
        let mut values = b[header..header + 2 * n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]));
        // Allocated zeroed on the heap and filled in place (w1 is set below)
        let mut net: Box<Self> = unsafe {
            let layout = Layout::new::<Self>();
            let ptr = alloc_zeroed(layout) as *mut Self;
            assert!(!ptr.is_null(), "out of memory");
            std::ptr::write(&mut (*ptr).w1, vec![Vector([0; HIDDEN]); kings * INPUTS]);
            std::ptr::write(&mut (*ptr).wdl, wdl);
            Box::from_raw(ptr)
        };
        for (sq, key) in net.key_of.iter_mut().enumerate() {
            *key = Key { base: (map[sq] as usize * INPUTS) as u16, flip: if version == 3 && sq & 7 >= 4 { 7 } else { 0 } };
        }
        let Network { w1, b1, w2, .. } = &mut *net;
        for v in w1.iter_mut().chain([b1]).chain(w2[..buckets].iter_mut().flatten()) {
            for x in v.0.iter_mut() {
                *x = values.next().unwrap();
            }
        }
        for (k, c) in b[header + 2 * n..body].chunks_exact(4).enumerate() {
            net.b2[k] = i32::from_le_bytes(c.try_into().unwrap());
        }
        for pieces in 0..=32 {
            net.bucket_of[pieces] = output_bucket(pieces, buckets) as u8;
        }
        Ok(Arc::from(net))
    }

    pub fn load(path: &Path) -> Result<Arc<Self>, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::from_bytes(&bytes)
    }

    /// The key of a perspective (0 = white) whose king is on `king` (a8 = 0)
    #[inline(always)]
    fn key(&self, perspective: usize, king: u8) -> Key {
        self.key_of[if perspective == 0 { king } else { king ^ 56 } as usize]
    }

    #[inline(always)]
    fn row(&self, feature: usize) -> &Vector {
        debug_assert!(feature < self.w1.len());
        // Safety: features are below king buckets * INPUTS (key bases are checked when loading)
        unsafe { self.w1.get_unchecked(feature) }
    }

    /// Output in centipawns for the side to move, from the two accumulators and the piece count
    #[inline(always)]
    fn output(&self, us: &Vector, them: &Vector, pieces: usize) -> i16 {
        let k = self.bucket_of[pieces.min(32)] as usize;
        let w2 = &self.w2[k];
        let sum = screlu_dot(us, &w2[0]) + screlu_dot(them, &w2[1]);
        ((sum as i64 / QA as i64 + self.b2[k] as i64) * SCALE / (QA as i64 * QB as i64)) as i16
    }
}

/// Sum of SCReLU(acc) * w: clamp(x, 0, QA)^2 * w. (v * w) fits an i16 (|w| <= 127), so the products
/// pair up as i16 x i16 -> i32 multiply-adds (vpmaddwd).
#[cfg(target_feature = "avx2")]
#[inline(always)]
fn screlu_dot(acc: &Vector, w: &Vector) -> i32 {
    use std::arch::x86_64::*;
    // Safety: Vector is 64-byte aligned and HIDDEN is a multiple of 16
    unsafe {
        let zero = _mm256_setzero_si256();
        let qa = _mm256_set1_epi16(QA as i16);
        let mut sum = _mm256_setzero_si256();
        for i in (0..HIDDEN).step_by(16) {
            let a = _mm256_load_si256(acc.0.as_ptr().add(i) as *const __m256i);
            let w = _mm256_load_si256(w.0.as_ptr().add(i) as *const __m256i);
            let v = _mm256_min_epi16(_mm256_max_epi16(a, zero), qa);
            sum = _mm256_add_epi32(sum, _mm256_madd_epi16(_mm256_mullo_epi16(v, w), v));
        }
        let s = _mm_add_epi32(_mm256_castsi256_si128(sum), _mm256_extracti128_si256::<1>(sum));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32::<0b01_00_11_10>(s));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32::<0b10_11_00_01>(s));
        _mm_cvtsi128_si32(s)
    }
}

#[cfg(all(target_family = "wasm", target_feature = "simd128"))]
#[inline(always)]
fn screlu_dot(acc: &Vector, w: &Vector) -> i32 {
    use std::arch::wasm32::*;
    // Safety: HIDDEN is a multiple of 32
    unsafe {
        let (zero, qa) = (i16x8_splat(0), i16x8_splat(QA as i16));
        let mut sums = [i32x4_splat(0); 4];
        for i in (0..HIDDEN).step_by(32) {
            for (j, sum) in sums.iter_mut().enumerate() {
                let x = v128_load(acc.0.as_ptr().add(i + 8 * j) as *const v128);
                let w = v128_load(w.0.as_ptr().add(i + 8 * j) as *const v128);
                let v = i16x8_min(i16x8_max(x, zero), qa);
                *sum = i32x4_add(*sum, i32x4_dot_i16x8(i16x8_mul(v, w), v));
            }
        }
        let s = i32x4_add(i32x4_add(sums[0], sums[1]), i32x4_add(sums[2], sums[3]));
        i32x4_extract_lane::<0>(s) + i32x4_extract_lane::<1>(s) + i32x4_extract_lane::<2>(s) + i32x4_extract_lane::<3>(s)
    }
}

#[cfg(not(any(target_feature = "avx2", all(target_family = "wasm", target_feature = "simd128"))))]
#[inline(always)]
fn screlu_dot(acc: &Vector, w: &Vector) -> i32 {
    let mut sum = 0i32;
    for i in 0..HIDDEN {
        let v = acc.0[i].clamp(0, QA as i16);
        sum += v.wrapping_mul(w.0[i]) as i32 * v as i32;
    }
    sum
}

/// Feature (row of w1) of a piece (index 0-11) on a square, from a perspective (0 = white) with key `k`
#[inline(always)]
fn feature(perspective: usize, piece: usize, square: usize, k: Key) -> usize {
    let square = square ^ k.flip as usize;
    k.base as usize + if perspective == 0 {
        piece * 64 + square
    } else {
        (if piece < 6 { piece + 6 } else { piece - 6 }) * 64 + (square ^ 56)
    }
}

/// The features a move adds and removes: (piece index, square)
#[derive(Clone, Copy, Default)]
pub struct Delta {
    add: [(u8, u8); 2],
    sub: [(u8, u8); 2],
    n_add: u8,
    n_sub: u8,
    /// Per perspective: its key changed (its accumulator is computed from scratch)
    refresh: [bool; 2],
}

impl Delta {
    #[inline(always)]
    fn of(pos: &Position, m: Move) -> Self {
        let mut d = Self::default();
        let us = pos.active_color.piece_offset() as u8;
        let them = 6 - us;
        let (src, dst) = (m.src(), m.dst());
        let piece = pos.piece_type_at(src) as u8 + us;
        d.sub[0] = (piece, src);
        d.add[0] = (if m.is_promotion() { m.promotion() as u8 + us } else { piece }, dst);
        d.n_add = 1;
        d.n_sub = 1;
        if m.is_enpassant() {
            let captured = if pos.active_color == Color::White { dst + 8 } else { dst - 8 };
            d.sub[1] = (PieceType::Pawn as u8 + them, captured);
            d.n_sub = 2;
        } else if m.is_capture() {
            d.sub[1] = (pos.piece_type_at(dst) as u8 + them, dst);
            d.n_sub = 2;
        } else if m.is_castle_ks() || m.is_castle_qs() {
            // Rook squares as in make_move (square 0 = a8)
            let back = if pos.active_color == Color::White { 56 } else { 0 };
            let (from, to) = if m.is_castle_ks() { (back + 7, back + 5) } else { (back, back + 3) };
            d.sub[1] = (PieceType::Rook as u8 + us, from);
            d.add[1] = (PieceType::Rook as u8 + us, to);
            d.n_add = 2;
            d.n_sub = 2;
        }
        d
    }
}

#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Accumulator([Vector; 2]);

/// The accumulator of a perspective for the last position refreshed with some key, and that
/// position's pieces (bitboards by piece index 0-11)
#[derive(Clone)]
struct CacheEntry {
    acc: Vector,
    pieces: [u64; 12],
}

/// Per-thread accumulator stack
#[derive(Clone)]
pub struct NnueState {
    net: Arc<Network>,
    acc: Box<[Accumulator]>,
    delta: [Delta; STACK],
    /// Per ply and perspective
    keys: [[Key; 2]; STACK],
    computed: [[bool; 2]; STACK],
    /// Per perspective and key (king bucket * 2 + mirrored)
    cache: Box<[[CacheEntry; 2 * MAX_KING_BUCKETS]; 2]>,
}

impl Key {
    #[inline(always)]
    fn index(self) -> usize {
        self.base as usize / INPUTS * 2 + (self.flip != 0) as usize
    }
}

/// x = x + rows in `add` - rows in `sub`, a block at a time (kept in registers)
#[inline(always)]
fn add_sub_rows(x: &mut Vector, add: &[&Vector], sub: &[&Vector]) {
    const BLOCK: usize = 64;
    for start in (0..HIDDEN).step_by(BLOCK) {
        let mut v: [i16; BLOCK] = x.0[start..start + BLOCK].try_into().unwrap();
        for row in add {
            let r: &[i16; BLOCK] = row.0[start..start + BLOCK].try_into().unwrap();
            for j in 0..BLOCK {
                v[j] = v[j].wrapping_add(r[j]);
            }
        }
        for row in sub {
            let r: &[i16; BLOCK] = row.0[start..start + BLOCK].try_into().unwrap();
            for j in 0..BLOCK {
                v[j] = v[j].wrapping_sub(r[j]);
            }
        }
        x.0[start..start + BLOCK].copy_from_slice(&v);
    }
}

/// out = prev + rows added - rows removed, for perspective `p` with key `k`
#[inline(always)]
fn apply<const ADD: usize, const SUB: usize>(net: &Network, p: usize, k: Key, prev: &Vector, out: &mut Vector, d: &Delta) {
    let add: [&Vector; ADD] = std::array::from_fn(|i| net.row(feature(p, d.add[i].0 as usize, d.add[i].1 as usize, k)));
    let sub: [&Vector; SUB] = std::array::from_fn(|i| net.row(feature(p, d.sub[i].0 as usize, d.sub[i].1 as usize, k)));
    let (src, dst) = (&prev.0, &mut out.0);
    for i in 0..HIDDEN {
        let mut x = src[i];
        for a in add {
            x = x.wrapping_add(a.0[i]);
        }
        for s in sub {
            x = x.wrapping_sub(s.0[i]);
        }
        dst[i] = x;
    }
}

impl NnueState {
    pub fn new(net: Arc<Network>) -> Self {
        // Empty cache entries: no pieces, so the first refresh with each key adds them all
        let empty = CacheEntry { acc: net.b1, pieces: [0; 12] };
        Self {
            net,
            acc: vec![Accumulator([Vector([0; HIDDEN]); 2]); STACK].into_boxed_slice(),
            delta: [Delta::default(); STACK],
            keys: [[Key::default(); 2]; STACK],
            computed: [[false; 2]; STACK],
            cache: Box::new(std::array::from_fn(|_| std::array::from_fn(|_| empty.clone()))),
        }
    }

    /// Whether this state belongs to `net`
    pub fn uses(&self, net: &Arc<Network>) -> bool {
        Arc::ptr_eq(&self.net, net)
    }

    /// Computes the accumulators of `pos` at `ply` from scratch
    pub fn refresh(&mut self, ply: usize, pos: &Position) {
        for p in 0..2 {
            let color = if p == 0 { Color::White } else { Color::Black };
            self.keys[ply][p] = self.net.key(p, pos.bb(color, PieceType::King).least_significant());
            self.refresh_perspective(ply, p, pos);
        }
    }

    /// Computes perspective `p`'s accumulator of `pos` at `ply` (with its key at `ply`) from the
    /// cached one for that key, and updates the cache
    fn refresh_perspective(&mut self, ply: usize, p: usize, pos: &Position) {
        let net = &*self.net;
        let k = self.keys[ply][p];
        let entry = &mut self.cache[p][k.index()];
        let (mut add, mut sub) = ([&net.b1; 32], [&net.b1; 32]);
        let (mut n_add, mut n_sub) = (0, 0);
        for (i, cached) in entry.pieces.iter_mut().enumerate() {
            let (color, piece) = index_to_piece(i);
            let now = pos.bb(color, piece).as_u64();
            let (mut added, mut removed) = (now & !*cached, *cached & !now);
            *cached = now;
            while added != 0 {
                add[n_add] = net.row(feature(p, i, added.trailing_zeros() as usize, k));
                added &= added - 1;
                n_add += 1;
            }
            while removed != 0 {
                sub[n_sub] = net.row(feature(p, i, removed.trailing_zeros() as usize, k));
                removed &= removed - 1;
                n_sub += 1;
            }
        }
        add_sub_rows(&mut entry.acc, &add[..n_add], &sub[..n_sub]);
        self.acc[ply].0[p] = entry.acc;
        self.computed[ply][p] = true;
    }

    /// Records the move from `pos` (at ply - 1) to the position at `ply`
    #[inline(always)]
    pub fn push(&mut self, ply: usize, pos: &Position, m: Move) {
        let mut d = Delta::of(pos, m);
        self.keys[ply] = self.keys[ply - 1];
        if pos.piece_type_at(m.src()) == PieceType::King {
            let p = if pos.active_color == Color::White { 0 } else { 1 };
            let k = self.net.key(p, m.dst());
            if k != self.keys[ply][p] {
                self.keys[ply][p] = k;
                d.refresh[p] = true;
            }
        }
        self.delta[ply] = d;
        self.computed[ply] = [false; 2];
    }

    /// A null move: the position at `ply` has the same pieces as at ply - 1
    #[inline(always)]
    pub fn push_null(&mut self, ply: usize) {
        self.delta[ply] = Delta::default();
        self.keys[ply] = self.keys[ply - 1];
        self.computed[ply] = [false; 2];
    }

    /// Applies the pending updates up to `ply` (`pos` is the position at `ply`)
    #[inline(always)]
    fn update(&mut self, ply: usize, pos: &Position) {
        for p in 0..2 {
            // Back to the last computed accumulator, unless the key changed on the way: then the
            // key at `ply` differs from the computed ones' and `ply` is computed from scratch
            let mut first = ply;
            while !self.computed[first][p] {
                if self.delta[first].refresh[p] {
                    self.refresh_perspective(ply, p, pos);
                    break
                }
                debug_assert!(first > 0, "no computed accumulator below ply {ply}");
                first -= 1;
            }
            if self.computed[ply][p] {
                continue
            }
            let k = self.keys[ply][p];
            for q in first + 1..=ply {
                let (before, after) = self.acc.split_at_mut(q);
                let (prev, out, d) = (&before[q - 1].0[p], &mut after[0].0[p], &self.delta[q]);
                match (d.n_add, d.n_sub) {
                    (1, 1) => apply::<1, 1>(&self.net, p, k, prev, out, d),
                    (1, 2) => apply::<1, 2>(&self.net, p, k, prev, out, d),
                    (2, 2) => apply::<2, 2>(&self.net, p, k, prev, out, d),
                    _ => *out = *prev,
                }
                self.computed[q][p] = true;
            }
        }
    }

    /// Evaluation in centipawns for the side to move of `pos`, the position at `ply`
    #[inline(always)]
    pub fn evaluate(&mut self, ply: usize, pos: &Position) -> i16 {
        self.update(ply, pos);
        let acc = &self.acc[ply];
        let (us, them) = if pos.active_color == Color::White { (&acc.0[0], &acc.0[1]) } else { (&acc.0[1], &acc.0[0]) };
        self.net.output(us, them, pos.all_occupancies.pop_count() as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_network_has_wdl_model() {
        let net = default_network();
        let c = net.wdl.expect("the embedded network has a win/draw/loss model");
        // a > 0 (draws possible at 0) and b > 0 across the material range
        for m in [17.0f32, 40.0, 78.0] {
            let t = m / 58.0;
            assert!(((c[0] * t + c[1]) * t + c[2]) * t + c[3] > 0.0);
            assert!(((c[4] * t + c[5]) * t + c[6]) * t + c[7] > 0.0);
        }
    }

    #[test]
    fn default_network_loads() {
        let net = default_network();
        let mut state = NnueState::new(net);
        let pos = Position::start_pos();
        state.refresh(0, &pos);
        // The start position is roughly balanced
        assert!(state.evaluate(0, &pos).abs() < 100);
    }

    /// A random network in the trainer's file format: v2 (output buckets) without king buckets, v3
    /// with `kings` king buckets (square bucket = rank + file, modulo `kings`)
    pub fn random_network_bytes(seed: u64, kings: usize) -> Vec<u8> {
        let mut s = seed;
        let mut next = move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as i64
        };
        let mut b = if kings == 0 { MAGIC2 } else { MAGIC3 }.to_vec();
        b.extend_from_slice(&(HIDDEN as u32).to_le_bytes());
        b.extend_from_slice(&(MAX_BUCKETS as u32).to_le_bytes());
        if kings > 0 {
            b.extend_from_slice(&(kings as u32).to_le_bytes());
            b.extend((0..64).map(|sq| ((sq / 8 + sq % 8) % kings) as u8));
        }
        let inputs = kings.max(1) * INPUTS * HIDDEN;
        for i in 0..inputs + HIDDEN + MAX_BUCKETS * 2 * HIDDEN {
            let v = if i < inputs + HIDDEN { next() % 61 - 30 } else { next() % 255 - 127 } as i16;
            b.extend_from_slice(&v.to_le_bytes());
        }
        for k in 0..MAX_BUCKETS {
            b.extend_from_slice(&(1234i32 - 300 * k as i32).to_le_bytes());
        }
        b
    }

    #[test]
    fn output_buckets() {
        assert_eq!((0..=32).map(|n| output_bucket(n, 1)).max(), Some(0));
        let eight: Vec<usize> = [2, 5, 6, 9, 10, 30, 32].iter().map(|&n| output_bucket(n, 8)).collect();
        assert_eq!(eight, [0, 0, 1, 1, 2, 7, 7]);
    }

    /// Incremental updates along random games must equal evaluating from scratch
    #[test]
    fn incremental_matches_refresh() {
        for kings in [0, 1, 5, 16] {
            incremental_matches_refresh_with(kings);
        }
    }

    fn incremental_matches_refresh_with(kings: usize) {
        let net = Network::from_bytes(&random_network_bytes(3, kings)).unwrap();
        let mut state = NnueState::new(net.clone());
        let mut fresh = NnueState::new(net);
        let mut rng = 0x1234_5678u64 + kings as u64;
        for fen in ["rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
                    "rnbqkb1r/pp1p1pPp/8/2p1pP2/1P1P4/3P3P/P1P1P3/RNBQKBNR w KQkq e6 0 1",
                    "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
                    // Kings and pawns: many king moves across buckets and the d/e files
                    "8/2k1p3/3p4/8/4P3/2K5/5P2/8 w - - 0 1"] {
            for _game in 0..20 {
                let mut pos = Position::from_fen(fen).unwrap();
                state.refresh(0, &pos);
                for ply in 1..60 {
                    let moves: Vec<Move> = pos.generate_moves().collect();
                    if moves.is_empty() {
                        break
                    }
                    rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17;
                    let m = moves[rng as usize % moves.len()];
                    if rng % 7 == 0 && !pos.is_in_check() {
                        // Null move (not in check: the other side could take the king)
                        state.push_null(ply);
                        pos.make_null_move();
                    } else {
                        state.push(ply, &pos, m);
                        pos.make_move(m);
                    }
                    // Evaluate only some plies, so several deltas are applied at once
                    if rng % 3 == 0 {
                        fresh.refresh(0, &pos);
                        assert_eq!(state.evaluate(ply, &pos), fresh.evaluate(0, &pos),
                            "{kings} king buckets: {fen} ply {ply} after {m}");
                    }
                }
            }
        }
    }
}
