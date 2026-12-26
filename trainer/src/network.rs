//! The network: (768 -> H) x 2 perspectives -> 1, with SCReLU on the hidden layer and output
//! buckets: separate output weights and bias per range of piece counts ([`bucket`]).
//!
//! Inputs are one-hot piece-square features seen from one side ("perspective"): own pieces first,
//! squares mirrored vertically for black. Both perspectives share the input weights (the
//! "feature transformer"); the side to move's accumulator comes first in the output layer.
//! The output, times [`SCALE`], is the evaluation in centipawns for the side to move.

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

/// Feature index of a piece (index 0-5 white pawn..king, 6-11 black) on a square (0 = a8)
/// from the view of a perspective (0 = white, 1 = black)
#[inline(always)]
pub fn feature(perspective: u8, square: u8, piece: u8) -> usize {
    let (color, kind) = ((piece / 6) as usize, (piece % 6) as usize);
    if perspective == 0 {
        color * 384 + kind * 64 + square as usize
    } else {
        (1 - color) * 384 + kind * 64 + (square ^ 56) as usize
    }
}

/// Active features of a position: (side to move's, other side's), and their count
#[inline(always)]
pub fn features(p: &PackedPosition, us: &mut [u16; 32], them: &mut [u16; 32]) -> usize {
    let mut n = 0;
    for (sq, piece) in p.pieces() {
        us[n] = feature(p.stm, sq, piece) as u16;
        them[n] = feature(1 - p.stm, sq, piece) as u16;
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
/// [w1 (INPUTS x H, row per feature) | b1 (H) | w2 (buckets x 2H) | b2 (buckets)]
#[derive(Clone)]
pub struct Network {
    pub hidden: usize,
    pub buckets: usize,
    pub params: Vec<f32>,
}

impl Network {
    pub fn param_count(hidden: usize, buckets: usize) -> usize {
        INPUTS * hidden + hidden + buckets * (2 * hidden + 1)
    }

    pub fn b1_offset(&self) -> usize { INPUTS * self.hidden }
    pub fn w2_offset(&self) -> usize { self.b1_offset() + self.hidden }
    pub fn b2_offset(&self) -> usize { self.w2_offset() + self.buckets * 2 * self.hidden }

    /// Random initialisation (uniform, scaled by fan-in), deterministic for a seed
    pub fn random(hidden: usize, buckets: usize, seed: u64) -> Self {
        let mut rng = Rng(seed);
        let mut net = Self { hidden, buckets, params: vec![0.0; Self::param_count(hidden, buckets)] };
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
        let (w1, rest) = self.params.split_at(INPUTS * h);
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

    /// Float checkpoint: magic, hidden size, (with output buckets) the number of buckets, then the
    /// parameters (f32, little endian)
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut b = Vec::with_capacity(16 + 4 * self.params.len());
        b.extend_from_slice(if self.buckets == 1 { b"CDBF32\0\0" } else { b"CDBF32B\0" });
        b.extend_from_slice(&(self.hidden as u32).to_le_bytes());
        if self.buckets != 1 {
            b.extend_from_slice(&(self.buckets as u32).to_le_bytes());
        }
        for p in &self.params {
            b.extend_from_slice(&p.to_le_bytes());
        }
        fs::write(path, b)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let b = fs::read(path)?;
        let bucketed = b.len() >= 16 && &b[0..8] == b"CDBF32B\0";
        if !bucketed && (b.len() < 12 || &b[0..8] != b"CDBF32\0\0") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a float checkpoint"));
        }
        let hidden = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        let (buckets, header) = if bucketed { (u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize, 16) } else { (1, 12) };
        let params: Vec<f32> = b[header..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        if buckets == 0 || params.len() != Self::param_count(hidden, buckets) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "wrong parameter count"));
        }
        Ok(Self { hidden, buckets, params })
    }

    /// The quantised network the engine uses
    pub fn quantise(&self) -> QuantisedNetwork {
        let h = self.hidden;
        let q = |x: f32, s: i32| (x * s as f32).round() as i32;
        let p = &self.params;
        QuantisedNetwork {
            hidden: h,
            buckets: self.buckets,
            w1: p[..INPUTS * h].iter().map(|&x| q(x, QA) as i16).collect(),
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
    pub w1: Vec<i16>,
    pub b1: Vec<i16>,
    pub w2: Vec<i16>,
    pub b2: Vec<i32>,
}

impl QuantisedNetwork {
    /// v1 without output buckets, v2 with
    const MAGIC: &'static [u8; 8] = b"CDBNNUE1";
    const MAGIC2: &'static [u8; 8] = b"CDBNNUE2";

    /// Format, little endian: magic, hidden size (u32), in v2 the number of output buckets (u32),
    /// w1 (i16 x INPUTS*H), b1 (i16 x H), w2 (i16 x buckets*2H), b2 (i32 x buckets).
    /// Networks with one bucket are written as v1.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut b = Vec::new();
        b.extend_from_slice(if self.buckets == 1 { Self::MAGIC } else { Self::MAGIC2 });
        b.extend_from_slice(&(self.hidden as u32).to_le_bytes());
        if self.buckets != 1 {
            b.extend_from_slice(&(self.buckets as u32).to_le_bytes());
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
        let v2 = b.len() >= 16 && &b[0..8] == Self::MAGIC2;
        if !v2 && (b.len() < 12 || &b[0..8] != Self::MAGIC) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a quantised network"));
        }
        let h = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        let (buckets, header) = if v2 { (u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize, 16) } else { (1, 12) };
        let n = INPUTS * h + h + buckets * 2 * h;
        if buckets == 0 || b.len() != header + 2 * n + 4 * buckets {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "wrong size"));
        }
        let v: Vec<i16> = b[header..header + 2 * n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        Ok(Self {
            hidden: h,
            buckets,
            w1: v[..INPUTS * h].to_vec(),
            b1: v[INPUTS * h..INPUTS * h + h].to_vec(),
            w2: v[INPUTS * h + h..].to_vec(),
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
