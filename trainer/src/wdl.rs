//! Win/draw/loss model of a network, fitted on self-play data that the network's own searches
//! scored (so that the scores have its scale), and appended to the network file.
//!
//! The model is Stockfish's: for a score x (centipawns, side to move) and the material m on the
//! board (pawn 1, knight and bishop 3, rook 5, queen 9; clamped to 17..78, used as m / 58),
//!   win  = 1 / (1 + exp((a(m) - x) / b(m)))
//!   loss = 1 / (1 + exp((a(m) + x) / b(m)))
//!   draw = 1 - win - loss
//! with a and b cubic polynomials in m / 58. The 8 coefficients (a3 a2 a1 a0 b3 b2 b1 b0, f32)
//! follow the network's weights as a trailer: b"WDL1" + 32 bytes.

use std::{fs, io::Read, path::Path};

use cadabra::PackedPosition;

/// Trailer tag after the network's weights
pub const WDL_TAG: &[u8; 4] = b"WDL1";
const BIN: i32 = 4;
const MAX_SCORE: i32 = 2000;
const BINS: usize = (2 * MAX_SCORE / BIN + 1) as usize;
const M_MIN: usize = 17;
const M_MAX: usize = 78;

fn material(p: &PackedPosition) -> usize {
    const V: [usize; 6] = [1, 3, 3, 5, 9, 0];
    let m: usize = p.pieces().map(|(_, piece)| V[piece as usize % 6]).sum();
    m.clamp(M_MIN, M_MAX)
}

/// Win, draw and loss counts per material value and score bin (side to move's view)
fn count(path: &Path, max: usize) -> (Vec<[u64; 3]>, u64) {
    let mut counts = vec![[0u64; 3]; (M_MAX + 1) * BINS];
    let mut file = fs::File::open(path).expect("cannot open data file");
    // A file still being written may end in part of a position: that part is ignored
    let total = (fs::metadata(path).expect("cannot read data file").len() as usize / PackedPosition::SIZE).min(max);
    let mut buf = vec![0u8; PackedPosition::SIZE << 16];
    let (mut left, mut used) = (total, 0u64);
    while left > 0 {
        let n = left.min(buf.len() / PackedPosition::SIZE);
        file.read_exact(&mut buf[..n * PackedPosition::SIZE]).expect("cannot read data file");
        for chunk in buf[..n * PackedPosition::SIZE].chunks_exact(PackedPosition::SIZE) {
            let p = PackedPosition::from_bytes(chunk);
            let white = p.stm == 0;
            let x = if white { p.score as i32 } else { -(p.score as i32) };
            if x.abs() > MAX_SCORE {
                continue
            }
            // result 0/1/2 from white's view -> 0 loss, 1 draw, 2 win for the side to move
            let r = if white { p.result } else { 2 - p.result } as usize;
            let bin = ((x + MAX_SCORE) / BIN) as usize;
            counts[material(&p) * BINS + bin][[2, 1, 0][r]] += 1; // [win, draw, loss]
            used += 1;
        }
        left -= n;
    }
    (counts, used)
}

fn sigmoid(z: f64) -> f64 {
    1.0 / (1.0 + (-z).exp())
}

/// a(m) and b(m) of the coefficients
fn ab(c: &[f64; 8], m: usize) -> (f64, f64) {
    let t = m as f64 / 58.0;
    (((c[0] * t + c[1]) * t + c[2]) * t + c[3], ((c[4] * t + c[5]) * t + c[6]) * t + c[7])
}

/// Mean log-likelihood of the counts under the model, and its gradient in the 8 coefficients
fn loglik(counts: &[[u64; 3]], c: &[f64; 8]) -> (f64, [f64; 8], u64) {
    let (mut ll, mut g, mut n) = (0.0, [0.0; 8], 0u64);
    for m in M_MIN..=M_MAX {
        let (a, b) = ab(c, m);
        if b <= 1.0 {
            return (f64::NEG_INFINITY, g, 1)
        }
        let t = m as f64 / 58.0;
        let pw = [t * t * t, t * t, t, 1.0];
        for bin in 0..BINS {
            let k = counts[m * BINS + bin];
            let total = k[0] + k[1] + k[2];
            if total == 0 {
                continue
            }
            let x = (bin as i32 * BIN - MAX_SCORE) as f64 + BIN as f64 / 2.0;
            let w = sigmoid((x - a) / b);
            let l = sigmoid((-x - a) / b);
            let d = (1.0 - w - l).max(1e-9);
            let (w, l) = (w.max(1e-9), l.max(1e-9));
            ll += k[0] as f64 * w.ln() + k[1] as f64 * d.ln() + k[2] as f64 * l.ln();
            // d/da and d/db of ln w, ln l, ln d
            let (dw_da, dw_db) = (-w * (1.0 - w) / b, -w * (1.0 - w) * (x - a) / (b * b));
            let (dl_da, dl_db) = (-l * (1.0 - l) / b, -l * (1.0 - l) * (-x - a) / (b * b));
            let da = k[0] as f64 * dw_da / w + k[2] as f64 * dl_da / l - k[1] as f64 * (dw_da + dl_da) / d;
            let db = k[0] as f64 * dw_db / w + k[2] as f64 * dl_db / l - k[1] as f64 * (dw_db + dl_db) / d;
            for i in 0..4 {
                g[i] += da * pw[i];
                g[4 + i] += db * pw[i];
            }
            n += total;
        }
    }
    let nf = n.max(1) as f64;
    (ll / nf, g.map(|v| v / nf), n)
}

/// Fits the 8 coefficients (Adam on the mean log-likelihood)
pub fn fit(path: &Path, max: usize) -> [f64; 8] {
    let (counts, used) = count(path, max);
    println!("{used} positions with |score| <= {MAX_SCORE}");
    // Start: no material dependence, a = 150, b = 100
    let mut c = [0.0, 0.0, 0.0, 150.0, 0.0, 0.0, 0.0, 100.0];
    let (mut m1, mut m2) = ([0.0f64; 8], [0.0f64; 8]);
    let (lr, b1, b2) = (0.5, 0.9, 0.999);
    let mut last = f64::NEG_INFINITY;
    for step in 1..=20000 {
        let (ll, g, _) = loglik(&counts, &c);
        for i in 0..8 {
            m1[i] = b1 * m1[i] + (1.0 - b1) * g[i];
            m2[i] = b2 * m2[i] + (1.0 - b2) * g[i] * g[i];
            let mh = m1[i] / (1.0 - b1.powi(step));
            let vh = m2[i] / (1.0 - b2.powi(step));
            c[i] += lr * mh / (vh.sqrt() + 1e-12);
        }
        if step % 2000 == 0 {
            println!("step {step}: mean log-likelihood {ll:.6}");
            if (ll - last).abs() < 1e-7 {
                break
            }
            last = ll;
        }
    }
    c
}

/// Prints the model's win/draw/loss at a few scores and materials
pub fn show(c: &[f64; 8]) {
    println!("coefficients a: {:.3} {:.3} {:.3} {:.3}  b: {:.3} {:.3} {:.3} {:.3}", c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]);
    for m in [78, 58, 40, 25, 17] {
        let (a, b) = ab(c, m);
        let row: Vec<String> = [0, 50, 100, 200, 400].iter().map(|&x| {
            let x = x as f64;
            let w = sigmoid((x - a) / b);
            let l = sigmoid((-x - a) / b);
            format!("{x:+4}: {:3.0}/{:3.0}/{:3.0}", 100.0 * w, 100.0 * (1.0 - w - l), 100.0 * l)
        }).collect();
        println!("material {m:2} (a {a:6.1}, b {b:5.1})  win/draw/loss %  {}", row.join("   "));
    }
}

/// Copies the network file with the model as its trailer (replacing an existing one)
pub fn write(net_in: &Path, net_out: &Path, c: &[f64; 8]) {
    let mut b = fs::read(net_in).expect("cannot read network file");
    if b.len() >= 36 && &b[b.len() - 36..b.len() - 32] == WDL_TAG {
        b.truncate(b.len() - 36);
    }
    b.extend_from_slice(WDL_TAG);
    for v in c {
        b.extend_from_slice(&(*v as f32).to_le_bytes());
    }
    fs::write(net_out, b).expect("cannot write network file");
}
