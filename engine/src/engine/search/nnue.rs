//! Neural network evaluation (NNUE): (768 -> HIDDEN) x 2 perspectives -> 1, SCReLU, with up to
//! [`MAX_BUCKETS`] output buckets (separate output weights by piece count).
//!
//! The network is trained by the `trainer` crate on self-play data from `cadabra datagen`. Input
//! features are one-hot (piece, square) seen from one side: own pieces first, squares mirrored
//! vertically for black. Each perspective's hidden layer (the accumulator) is kept per ply and
//! updated incrementally: a move only records which features it adds and removes ([`Delta`]), and
//! the update is applied when a position is evaluated (most nodes are, but not those cut off before
//! their static evaluation). No refreshes are needed except at the root: the features do not depend
//! on the king square.
//!
//! The default network is embedded in the binary ([`DEFAULT_NETWORK`]); the EvalFile option can
//! load another one, or select the handcrafted evaluation.

use std::{alloc::{alloc_zeroed, Layout}, path::Path, sync::{Arc, LazyLock, RwLock}};

use super::*;

/// Hidden layer size per perspective (fixed at compile time; the network file must match)
pub const HIDDEN: usize = 512;
const INPUTS: usize = 768;
/// Quantisation of the feature transformer (and the clamp range of SCReLU)
const QA: i32 = 255;
/// Quantisation of the output weights
const QB: i32 = 64;
/// Network output units to centipawns
const SCALE: i64 = 400;
const _: () = assert!(HIDDEN % 16 == 0);
/// File formats: v1 without output buckets, v2 with
const MAGIC: &[u8; 8] = b"CDBNNUE1";
const MAGIC2: &[u8; 8] = b"CDBNNUE2";
/// Most output buckets a network file may have
pub const MAX_BUCKETS: usize = 8;
/// Accumulator stack entries: one per ply (children of ply MAX_DEPTH - 1 are at ply MAX_DEPTH)
const STACK: usize = MAX_DEPTH as usize + 1;

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Vector(pub [i16; HIDDEN]);

/// Quantised network weights
#[repr(C)]
pub struct Network {
    /// Feature transformer, one row per input feature
    w1: [Vector; INPUTS],
    b1: Vector,
    /// Output weights per bucket: side to move's half, then the other side's
    w2: [[Vector; 2]; MAX_BUCKETS],
    b2: [i32; MAX_BUCKETS],
    /// Output bucket by piece count (0-32)
    bucket_of: [u8; 33],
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
    /// Parses the trainer's quantised format, little endian: magic, hidden size (u32), in v2 the
    /// number of output buckets (u32), w1 (i16 x INPUTS*H), b1 (i16 x H), w2 (i16 x buckets*2H),
    /// b2 (i32 x buckets)
    pub fn from_bytes(b: &[u8]) -> Result<Arc<Self>, String> {
        if b.len() < 12 || (&b[0..8] != MAGIC && &b[0..8] != MAGIC2) {
            return Err("not a Cadabra network file".into())
        }
        let hidden = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        if hidden != HIDDEN {
            return Err(format!("network has hidden size {hidden}, this build expects {HIDDEN}"))
        }
        let (buckets, header) = if &b[0..8] == MAGIC2 {
            if b.len() < 16 {
                return Err("network file has the wrong size".into())
            }
            (u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize, 16)
        } else {
            (1, 12)
        };
        if buckets == 0 || buckets > MAX_BUCKETS {
            return Err(format!("network has {buckets} output buckets, at most {MAX_BUCKETS} are supported"))
        }
        let n = INPUTS * HIDDEN + HIDDEN + buckets * 2 * HIDDEN;
        if b.len() != header + 2 * n + 4 * buckets {
            return Err("network file has the wrong size".into())
        }
        let mut values = b[header..header + 2 * n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]));
        // Too large for the stack: allocate zeroed on the heap and fill in place
        let mut net: Box<Self> = unsafe {
            let layout = Layout::new::<Self>();
            let ptr = alloc_zeroed(layout) as *mut Self;
            assert!(!ptr.is_null(), "out of memory");
            Box::from_raw(ptr)
        };
        for v in net.w1.iter_mut().chain([&mut net.b1]).chain(net.w2[..buckets].iter_mut().flatten()) {
            for x in v.0.iter_mut() {
                *x = values.next().unwrap();
            }
        }
        for (k, c) in b[header + 2 * n..].chunks_exact(4).enumerate() {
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

#[cfg(not(target_feature = "avx2"))]
#[inline(always)]
fn screlu_dot(acc: &Vector, w: &Vector) -> i32 {
    let mut sum = 0i32;
    for i in 0..HIDDEN {
        let v = acc.0[i].clamp(0, QA as i16);
        sum += v.wrapping_mul(w.0[i]) as i32 * v as i32;
    }
    sum
}

/// Feature (row of w1) of a piece (index 0-11) on a square, from a perspective (0 = white)
#[inline(always)]
fn feature(perspective: usize, piece: usize, square: usize) -> usize {
    if perspective == 0 {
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

/// Per-thread accumulator stack
#[derive(Clone)]
pub struct NnueState {
    net: Arc<Network>,
    acc: Box<[Accumulator]>,
    delta: [Delta; STACK],
    computed: [bool; STACK],
}

/// out = prev + rows added - rows removed, for both perspectives
#[inline(always)]
fn apply<const ADD: usize, const SUB: usize>(net: &Network, prev: &Accumulator, out: &mut Accumulator, d: &Delta) {
    for p in 0..2 {
        let add: [&Vector; ADD] = std::array::from_fn(|i| &net.w1[feature(p, d.add[i].0 as usize, d.add[i].1 as usize)]);
        let sub: [&Vector; SUB] = std::array::from_fn(|i| &net.w1[feature(p, d.sub[i].0 as usize, d.sub[i].1 as usize)]);
        let (src, dst) = (&prev.0[p].0, &mut out.0[p].0);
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
}

impl NnueState {
    pub fn new(net: Arc<Network>) -> Self {
        Self {
            net,
            acc: vec![Accumulator([Vector([0; HIDDEN]); 2]); STACK].into_boxed_slice(),
            delta: [Delta::default(); STACK],
            computed: [false; STACK],
        }
    }

    /// Computes the accumulators of `pos` at `ply` from scratch
    pub fn refresh(&mut self, ply: usize, pos: &Position) {
        let net = &*self.net;
        let acc = &mut self.acc[ply];
        acc.0 = [net.b1; 2];
        for sq in 0..64u8 {
            let (color, piece) = pos.piece_at(sq);
            if piece == PieceType::Empty {
                continue
            }
            let index = piece.index(color);
            for p in 0..2 {
                let row = &net.w1[feature(p, index, sq as usize)];
                for (x, w) in acc.0[p].0.iter_mut().zip(row.0.iter()) {
                    *x = x.wrapping_add(*w);
                }
            }
        }
        self.computed[ply] = true;
    }

    /// Records the move from `pos` (at ply - 1) to the position at `ply`
    #[inline(always)]
    pub fn push(&mut self, ply: usize, pos: &Position, m: Move) {
        self.delta[ply] = Delta::of(pos, m);
        self.computed[ply] = false;
    }

    /// A null move: the position at `ply` has the same pieces as at ply - 1
    #[inline(always)]
    pub fn push_null(&mut self, ply: usize) {
        self.delta[ply] = Delta::default();
        self.computed[ply] = false;
    }

    /// Applies the pending updates up to `ply`
    #[inline(always)]
    fn update(&mut self, ply: usize) {
        let mut first = ply;
        while !self.computed[first] {
            debug_assert!(first > 0, "no computed accumulator below ply {ply}");
            first -= 1;
        }
        for q in first + 1..=ply {
            let (before, after) = self.acc.split_at_mut(q);
            let (prev, out, d) = (&before[q - 1], &mut after[0], &self.delta[q]);
            match (d.n_add, d.n_sub) {
                (1, 1) => apply::<1, 1>(&self.net, prev, out, d),
                (1, 2) => apply::<1, 2>(&self.net, prev, out, d),
                (2, 2) => apply::<2, 2>(&self.net, prev, out, d),
                _ => *out = *prev,
            }
            self.computed[q] = true;
        }
    }

    /// Evaluation in centipawns for the side to move of `pos`, the position at `ply`
    #[inline(always)]
    pub fn evaluate(&mut self, ply: usize, pos: &Position) -> i16 {
        self.update(ply);
        let acc = &self.acc[ply];
        let (us, them) = if pos.active_color == Color::White { (&acc.0[0], &acc.0[1]) } else { (&acc.0[1], &acc.0[0]) };
        self.net.output(us, them, pos.all_occupancies.pop_count() as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_network_loads() {
        let net = default_network();
        let mut state = NnueState::new(net);
        let pos = Position::start_pos();
        state.refresh(0, &pos);
        // The start position is roughly balanced
        assert!(state.evaluate(0, &pos).abs() < 100);
    }

    /// A random network in the trainer's file format (v2, with output buckets)
    pub fn random_network_bytes(seed: u64) -> Vec<u8> {
        let mut s = seed;
        let mut next = move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as i64
        };
        let mut b = MAGIC2.to_vec();
        b.extend_from_slice(&(HIDDEN as u32).to_le_bytes());
        b.extend_from_slice(&(MAX_BUCKETS as u32).to_le_bytes());
        for i in 0..INPUTS * HIDDEN + HIDDEN + MAX_BUCKETS * 2 * HIDDEN {
            let v = if i < INPUTS * HIDDEN + HIDDEN { next() % 61 - 30 } else { next() % 255 - 127 } as i16;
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
        let net = Network::from_bytes(&random_network_bytes(3)).unwrap();
        let mut state = NnueState::new(net.clone());
        let mut fresh = NnueState::new(net);
        let mut rng = 0x1234_5678u64;
        for fen in ["rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
                    "rnbqkb1r/pp1p1pPp/8/2p1pP2/1P1P4/3P3P/P1P1P3/RNBQKBNR w KQkq e6 0 1",
                    "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1"] {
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
                    if rng % 7 == 0 {
                        // Null move (only legal-ish, but the features do not care)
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
                            "{fen} ply {ply} after {m}");
                    }
                }
            }
        }
    }
}
