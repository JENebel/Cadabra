//! The network: (768 x king buckets -> H) x 2 perspectives -> 1, with SCReLU on the hidden layer
//! and output buckets: separate output weights and bias per range of piece counts ([`bucket`]).
//!
//! Inputs are one-hot piece-square features seen from one side ("perspective"): own pieces first,
//! squares mirrored vertically for black. Both perspectives share the input weights (the
//! "feature transformer"); the side to move's accumulator comes first in the output layer.
//! With king buckets ([`KingLayout`]) there is one set of input weights per bucket of the
//! perspective's own king square, and the board is mirrored horizontally when that king is on
//! files e-h. The output, times [`SCALE`], is the evaluation in centipawns for the side to move.

use std::{fs, io, path::Path};

use cadabra::PackedPosition;

pub const INPUTS: usize = 768;
/// Output units to centipawns
pub const SCALE: f32 = 400.0;
/// Quantisation of the feature transformer (accumulator values, clamp range of SCReLU)
pub const QA: i32 = 255;
/// Quantisation of the output weights
pub const QB: i32 = 64;
/// Weights are kept within +-CLIP so the quantised products fit (255 * 127 fits an i16)
pub const CLIP: f32 = 1.98;

/// King buckets: the bucket of each own king square seen from the perspective (rank 1 = squares
/// 56-63, a8 = 0). `mirror` is false only for the layout without king buckets (one bucket, no
/// mirroring: the v1/v2 formats); with it, squares are mirrored horizontally when the king is on
/// files e-h, so the map only matters on files a-d.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KingLayout {
    pub count: usize,
    pub map: [u8; 64],
    pub mirror: bool,
}

impl KingLayout {
    pub const NONE: Self = Self { count: 1, map: [0; 64], mirror: false };

    /// Layouts by name: "none"; "mirror" (one bucket, mirrored); "4": back rank a-b, c-d, second
    /// rank, the rest; "8": each back rank square a-d, second rank a-b and c-d, third and fourth
    /// ranks, the rest; "16": each square of ranks 1-2 (files a-d), ranks 3, 4, 5-6 and 7-8 in
    /// halves (files a-b, c-d)
    pub fn preset(name: &str) -> Option<Self> {
        let bucket: fn(usize, usize) -> u8 = match name {
            "none" => return Some(Self::NONE),
            "mirror" => |_, _| 0,
            "4" => |r, f| match r { 0 => (f / 2) as u8, 1 => 2, _ => 3 },
            "8" => |r, f| match r { 0 => f as u8, 1 => 4 + (f / 2) as u8, 2 | 3 => 6, _ => 7 },
            "16" => |r, f| match r { 0 | 1 => (4 * r + f) as u8, 2 => 8 + (f / 2) as u8, 3 => 10 + (f / 2) as u8,
                                     4 | 5 => 12 + (f / 2) as u8, _ => 14 + (f / 2) as u8 },
            _ => return None,
        };
        let mut map = [0u8; 64];
        for (sq, b) in map.iter_mut().enumerate() {
            let (rank, file) = (7 - sq / 8, sq % 8);
            *b = bucket(rank, file.min(7 - file));
        }
        let count = *map.iter().max().unwrap() as usize + 1;
        Some(Self { count, map, mirror: true })
    }

    /// Number of input features
    pub fn inputs(&self) -> usize {
        self.count * INPUTS
    }

    /// First feature and square mirroring (xor) of a perspective whose king is on `king` (a8 = 0)
    #[inline(always)]
    fn key(&self, perspective: u8, king: u8) -> (usize, u8) {
        let rel = if perspective == 0 { king } else { king ^ 56 };
        (self.map[rel as usize] as usize * INPUTS, if self.mirror && rel & 7 >= 4 { 7 } else { 0 })
    }
}

/// Feature index of a piece (index 0-5 white pawn..king, 6-11 black) on a square (0 = a8) from
/// the view of a perspective (0 = white, 1 = black) with key `(base, flip)` ([`KingLayout`])
#[inline(always)]
pub fn feature(perspective: u8, square: u8, piece: u8, (base, flip): (usize, u8)) -> usize {
    let (color, kind) = ((piece / 6) as usize, (piece % 6) as usize);
    let square = square ^ flip;
    base + if perspective == 0 {
        color * 384 + kind * 64 + square as usize
    } else {
        (1 - color) * 384 + kind * 64 + (square ^ 56) as usize
    }
}

/// Active features of a position: (side to move's, other side's), and their count
#[inline(always)]
pub fn features(p: &PackedPosition, kings: &KingLayout, us: &mut [u16; 32], them: &mut [u16; 32]) -> usize {
    let mut king = [0u8; 2];
    for (sq, piece) in p.pieces() {
        if piece % 6 == 5 {
            king[(piece / 6) as usize] = sq;
        }
    }
    let (ku, kt) = (kings.key(p.stm, king[p.stm as usize]), kings.key(1 - p.stm, king[1 - p.stm as usize]));
    let mut n = 0;
    for (sq, piece) in p.pieces() {
        us[n] = feature(p.stm, sq, piece, ku) as u16;
        them[n] = feature(1 - p.stm, sq, piece, kt) as u16;
        n += 1;
    }
    n
}

/// Output bucket of a position with `pieces` pieces (kings included); the engine uses the same formula
#[inline(always)]
pub fn bucket(pieces: usize, buckets: usize) -> usize {
    (pieces.saturating_sub(2) / 32usize.div_ceil(buckets)).min(buckets - 1)
}

#[inline(always)]
pub fn screlu(x: f32) -> f32 {
    let c = x.clamp(0.0, 1.0);
    c * c
}

/// Float parameters in one flat vector:
/// [w1 (inputs x H, row per feature) | b1 (H) | w2 (buckets x 2H) | b2 (buckets)]
#[derive(Clone)]
pub struct Network {
    pub hidden: usize,
    pub buckets: usize,
    pub kings: KingLayout,
    pub params: Vec<f32>,
}

/// Writes a king layout after the header of a v3 / king-bucket file
fn write_kings(b: &mut Vec<u8>, kings: &KingLayout) {
    b.extend_from_slice(&(kings.count as u32).to_le_bytes());
    b.extend_from_slice(&kings.map);
}

/// Reads a king layout (count u32, map 64 bytes) at `b[i..]`
fn read_kings(b: &[u8], i: usize) -> io::Result<KingLayout> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad king bucket layout");
    let count = u32::from_le_bytes(b.get(i..i + 4).ok_or_else(bad)?.try_into().unwrap()) as usize;
    let map: [u8; 64] = b.get(i + 4..i + 68).ok_or_else(bad)?.try_into().unwrap();
    if count == 0 || map.iter().any(|&k| k as usize >= count) {
        return Err(bad())
    }
    Ok(KingLayout { count, map, mirror: true })
}

impl Network {
    pub fn param_count(hidden: usize, buckets: usize, kings: &KingLayout) -> usize {
        kings.inputs() * hidden + hidden + buckets * (2 * hidden + 1)
    }

    pub fn b1_offset(&self) -> usize { self.kings.inputs() * self.hidden }
    pub fn w2_offset(&self) -> usize { self.b1_offset() + self.hidden }
    pub fn b2_offset(&self) -> usize { self.w2_offset() + self.buckets * 2 * self.hidden }

    /// Random initialisation (uniform, scaled by fan-in), deterministic for a seed
    pub fn random(hidden: usize, buckets: usize, kings: KingLayout, seed: u64) -> Self {
        let mut rng = Rng(seed);
        let mut net = Self { hidden, buckets, kings, params: vec![0.0; Self::param_count(hidden, buckets, &kings)] };
        let (b1, w2, b2) = (net.b1_offset(), net.w2_offset(), net.b2_offset());
        let w1_range = 1.0 / (32.0f32).sqrt();
        let w2_range = 1.0 / (2.0 * hidden as f32).sqrt();
        for (i, p) in net.params.iter_mut().enumerate() {
            *p = if i < b1 { rng.uniform() * w1_range } else if i >= w2 && i < b2 { rng.uniform() * w2_range } else { 0.0 };
        }
        net
    }

    /// Output (in units of SCALE centipawns) for the side to move; the bucket from the piece count
    pub fn forward(&self, us: &[u16], them: &[u16], acc_us: &mut [f32], acc_them: &mut [f32]) -> f32 {
        let h = self.hidden;
        let k = bucket(us.len(), self.buckets);
        let (w1, rest) = self.params.split_at(self.kings.inputs() * h);
        let (b1, rest) = rest.split_at(h);
        let (w2, b2) = rest.split_at(self.buckets * 2 * h);
        let (w2, b2) = (&w2[k * 2 * h..(k + 1) * 2 * h], &b2[k..]);
        acc_us.copy_from_slice(b1);
        acc_them.copy_from_slice(b1);
        for &f in us {
            let row = &w1[f as usize * h..(f as usize + 1) * h];
            for (a, w) in acc_us.iter_mut().zip(row) { *a += w }
        }
        for &f in them {
            let row = &w1[f as usize * h..(f as usize + 1) * h];
            for (a, w) in acc_them.iter_mut().zip(row) { *a += w }
        }
        let mut out = b2[0];
        for j in 0..h {
            out += screlu(acc_us[j]) * w2[j] + screlu(acc_them[j]) * w2[h + j];
        }
        out
    }

    /// Float checkpoint: magic, hidden size, (with output or king buckets) the number of output
    /// buckets, (with king buckets) the king layout, then the parameters (f32, little endian)
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut b = Vec::with_capacity(84 + 4 * self.params.len());
        let kings = self.kings != KingLayout::NONE;
        b.extend_from_slice(if kings { b"CDBF32K\0" } else if self.buckets == 1 { b"CDBF32\0\0" } else { b"CDBF32B\0" });
        b.extend_from_slice(&(self.hidden as u32).to_le_bytes());
        if self.buckets != 1 || kings {
            b.extend_from_slice(&(self.buckets as u32).to_le_bytes());
        }
        if kings {
            write_kings(&mut b, &self.kings);
        }
        for p in &self.params {
            b.extend_from_slice(&p.to_le_bytes());
        }
        fs::write(path, b)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let b = fs::read(path)?;
        let version = match b.get(0..8) {
            Some(m) if m == b"CDBF32\0\0" => 1,
            Some(m) if m == b"CDBF32B\0" => 2,
            Some(m) if m == b"CDBF32K\0" => 3,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a float checkpoint")),
        };
        let header = [12, 16, 84][version - 1];
        if b.len() < header {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a float checkpoint"));
        }
        let hidden = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        let buckets = if version >= 2 { u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize } else { 1 };
        let kings = if version == 3 { read_kings(&b, 16)? } else { KingLayout::NONE };
        let params: Vec<f32> = b[header..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        if buckets == 0 || params.len() != Self::param_count(hidden, buckets, &kings) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "wrong parameter count"));
        }
        Ok(Self { hidden, buckets, kings, params })
    }

    /// The quantised network the engine uses
    pub fn quantise(&self) -> QuantisedNetwork {
        let h = self.hidden;
        let q = |x: f32, s: i32| (x * s as f32).round() as i32;
        let p = &self.params;
        QuantisedNetwork {
            hidden: h,
            buckets: self.buckets,
            kings: self.kings,
            w1: p[..self.kings.inputs() * h].iter().map(|&x| q(x, QA) as i16).collect(),
            b1: p[self.b1_offset()..self.w2_offset()].iter().map(|&x| q(x, QA) as i16).collect(),
            w2: p[self.w2_offset()..self.b2_offset()].iter().map(|&x| q(x, QB) as i16).collect(),
            b2: p[self.b2_offset()..].iter().map(|&x| q(x, QA * QB)).collect(),
        }
    }
}

/// Integer network as used by the engine
pub struct QuantisedNetwork {
    pub hidden: usize,
    pub buckets: usize,
    pub kings: KingLayout,
    pub w1: Vec<i16>,
    pub b1: Vec<i16>,
    pub w2: Vec<i16>,
    pub b2: Vec<i32>,
}

impl QuantisedNetwork {
    /// v1 without output buckets, v2 with, v3 with output and king buckets
    const MAGIC: &'static [u8; 8] = b"CDBNNUE1";
    const MAGIC2: &'static [u8; 8] = b"CDBNNUE2";
    const MAGIC3: &'static [u8; 8] = b"CDBNNUE3";

    /// Format, little endian: magic, hidden size (u32), in v2 and v3 the number of output buckets
    /// (u32), in v3 the king layout (count u32, map 64 bytes), then w1 (i16 x inputs*H), b1 (i16 x
    /// H), w2 (i16 x buckets*2H), b2 (i32 x buckets). Networks without king buckets and with one
    /// output bucket are written as v1, with more output buckets as v2.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut b = Vec::new();
        let kings = self.kings != KingLayout::NONE;
        b.extend_from_slice(if kings { Self::MAGIC3 } else if self.buckets == 1 { Self::MAGIC } else { Self::MAGIC2 });
        b.extend_from_slice(&(self.hidden as u32).to_le_bytes());
        if self.buckets != 1 || kings {
            b.extend_from_slice(&(self.buckets as u32).to_le_bytes());
        }
        if kings {
            write_kings(&mut b, &self.kings);
        }
        for v in self.w1.iter().chain(&self.b1).chain(&self.w2) {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in &self.b2 {
            b.extend_from_slice(&v.to_le_bytes());
        }
        fs::write(path, b)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let b = fs::read(path)?;
        let version = match b.get(0..8) {
            Some(m) if m == Self::MAGIC => 1,
            Some(m) if m == Self::MAGIC2 => 2,
            Some(m) if m == Self::MAGIC3 => 3,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a quantised network")),
        };
        let header = [12, 16, 84][version - 1];
        if b.len() < header {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "wrong size"));
        }
        let h = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        let buckets = if version >= 2 { u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize } else { 1 };
        let kings = if version == 3 { read_kings(&b, 16)? } else { KingLayout::NONE };
        let w1n = kings.inputs() * h;
        let n = w1n + h + buckets * 2 * h;
        if buckets == 0 || b.len() != header + 2 * n + 4 * buckets {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "wrong size"));
        }
        let v: Vec<i16> = b[header..header + 2 * n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        Ok(Self {
            hidden: h,
            buckets,
            kings,
            w1: v[..w1n].to_vec(),
            b1: v[w1n..w1n + h].to_vec(),
            w2: v[w1n + h..].to_vec(),
            b2: b[header + 2 * n..].chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect(),
        })
    }

    /// Evaluation in centipawns for the side to move (reference implementation)
    pub fn evaluate(&self, us: &[u16], them: &[u16]) -> i32 {
        let h = self.hidden;
        let k = bucket(us.len(), self.buckets);
        let (w2, b2) = (&self.w2[k * 2 * h..(k + 1) * 2 * h], self.b2[k]);
        let acc = |features: &[u16]| -> Vec<i32> {
            let mut a: Vec<i32> = self.b1.iter().map(|&x| x as i32).collect();
            for &f in features {
                for (x, &w) in a.iter_mut().zip(&self.w1[f as usize * h..(f as usize + 1) * h]) {
                    *x += w as i32;
                }
            }
            a
        };
        let (au, at) = (acc(us), acc(them));
        let mut sum: i64 = 0;
        for j in 0..h {
            let u = au[j].clamp(0, QA) as i64;
            let t = at[j].clamp(0, QA) as i64;
            sum += u * u * w2[j] as i64 + t * t * w2[h + j] as i64;
        }
        ((sum / QA as i64 + b2 as i64) * SCALE as i64 / (QA as i64 * QB as i64)) as i32
    }
}

/// splitmix64
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [-1, 1)
    pub fn uniform(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}
