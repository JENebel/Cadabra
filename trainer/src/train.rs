//! Mini-batch training with AdamW, gradients computed in parallel over slices of each batch.

use std::{fs, io::{Read, Write}, path::Path, time::Instant};

use cadabra::PackedPosition;
use rayon::prelude::*;

use crate::network::*;

pub struct Config {
    pub hidden: usize,
    /// Output buckets (by piece count)
    pub buckets: usize,
    /// King buckets of the input weights
    pub kings: KingLayout,
    pub epochs: usize,
    pub batch: usize,
    pub lr: f32,
    /// Final learning rate as a fraction of lr (cosine decay)
    pub lr_end: f32,
    /// Weight of the game result in the target (the rest is the search score)
    pub wdl: f32,
    pub weight_decay: f32,
    /// Fraction of the data (taken from the end, i.e. whole games) held out for validation
    pub valid: f32,
    pub seed: u64,
    pub resume: Option<String>,
    /// Train on the GPU
    pub gpu: bool,
    /// Positions left out, as if data generation had ended games earlier
    pub cut: Cut,
}

/// Earlier game ends, simulated on existing data: the positions that data generation would not
/// have recorded are left out, to see what ending games earlier would save and cost.
#[derive(Clone, Copy, Default, Debug)]
pub struct Cut {
    /// End a game when the score (white's view) was this far from 0, on the same side, in 4
    /// recorded positions in a row (datagen: 4 searches in a row at 2000). 0: off
    pub adjudicate: i16,
    /// End a game this many positions after its first position with 5 pieces or fewer, when
    /// the tables call that one a draw. None: off
    pub tb_draw_keep: Option<usize>,
}

impl Cut {
    pub fn is_on(&self) -> bool {
        self.adjudicate > 0 || self.tb_draw_keep.is_some()
    }
}

/// Whether `p` starts a new game after `prev`. Data files have no game marks, but within a game
/// the number of pieces never grows, and all positions with more than 5 pieces have the game's
/// result (those with 5 or fewer may have their own, from the tables).
#[inline(always)]
pub fn new_game(prev: &PackedPosition, p: &PackedPosition) -> bool {
    let (a, b) = (prev.occupancy.count_ones(), p.occupancy.count_ones());
    b > a || (a > 5 && b > 5 && prev.result != p.result)
}

/// Leaves out the positions after the simulated end of each game; prints what was left out.
/// The results stay those of the played games (an adjudicated game could in rare cases have
/// ended otherwise), and only recorded positions count towards the 4 in a row, so the cut
/// is a little later than datagen's would be.
pub fn cut_data(data: Vec<PackedPosition>, cut: Cut) -> Vec<PackedPosition> {
    if !cut.is_on() {
        return data
    }
    let before = data.len();
    let (mut games, mut cut_adj, mut cut_tb, mut dropped_adj, mut dropped_tb) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut kept = Vec::with_capacity(data.len());
    // State of the current game: which cut ended it (0 none, 1 adjudication, 2 tables draw),
    // the current run of decided scores and its side, positions since the first tables draw
    let (mut ended, mut run, mut side, mut since_tb, mut tb_checked) = (0u8, 0usize, 0i8, None::<usize>, false);
    let mut prev: Option<PackedPosition> = None;
    for p in data {
        if prev.is_none_or(|q| new_game(&q, &p)) {
            games += 1;
            (ended, run, side, since_tb, tb_checked) = (0, 0, 0, None, false);
        }
        prev = Some(p);
        if ended == 0 && cut.adjudicate > 0 {
            let s = if p.score >= cut.adjudicate { 1 } else if p.score <= -cut.adjudicate { -1 } else { 0 };
            if s != 0 && s == side { run += 1 } else { run = (s != 0) as usize; side = s }
            if run >= 4 {
                ended = 1;
                cut_adj += 1;
            }
        }
        if ended == 0 {
            if let Some(keep) = cut.tb_draw_keep {
                if !tb_checked && p.occupancy.count_ones() <= 5 {
                    tb_checked = true;
                    if p.result == 1 {
                        since_tb = Some(0);
                    }
                }
                if let Some(n) = since_tb.as_mut() {
                    if *n >= keep {
                        ended = 2;
                        cut_tb += 1;
                    }
                    *n += 1;
                }
            }
        }
        match ended {
            0 => kept.push(p),
            1 => dropped_adj += 1,
            _ => dropped_tb += 1,
        }
    }
    let pct = |x: usize| 100.0 * x as f64 / before.max(1) as f64;
    println!("cut {cut:?}: {games} games; {cut_adj} adjudicated earlier ({dropped_adj} positions, {:.1}%), {cut_tb} tables draws ended earlier ({dropped_tb} positions, {:.1}%); {} of {before} positions kept ({:.1}%)",
        pct(dropped_adj), pct(dropped_tb), kept.len(), 100.0 - pct(dropped_adj + dropped_tb));
    kept
}

#[inline(always)]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Training target for the side to move in [0, 1]
#[inline(always)]
pub(crate) fn target(p: &PackedPosition, wdl: f32) -> f32 {
    let white_score = sigmoid(p.score as f32 / SCALE);
    let white_result = p.result as f32 / 2.0;
    let t = (1.0 - wdl) * white_score + wdl * white_result;
    if p.stm == 0 { t } else { 1.0 - t }
}

/// Adds the loss gradient of one position to `g`; returns its loss
pub(crate) fn accumulate(net: &Network, p: &PackedPosition, wdl: f32, g: &mut [f32], acc_us: &mut [f32], acc_them: &mut [f32]) -> f32 {
    let h = net.hidden;
    let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
    let n = features(p, &net.kings, &mut us, &mut them);
    let out = net.forward(&us[..n], &them[..n], acc_us, acc_them);
    let prob = sigmoid(out);
    let err = prob - target(p, wdl);
    let d_out = 2.0 * err * prob * (1.0 - prob);

    // This position's output bucket
    let k = bucket(n, net.buckets);
    let (b1o, w2o, b2o) = (net.b1_offset(), net.w2_offset() + k * 2 * h, net.b2_offset() + k);
    let w2 = &net.params[w2o..w2o + 2 * h];
    g[b2o] += d_out;
    // Hidden layer gradients, reusing the accumulator buffers
    for j in 0..h {
        let (u, t) = (acc_us[j], acc_them[j]);
        g[w2o + j] += d_out * screlu(u);
        g[w2o + h + j] += d_out * screlu(t);
        let du = if u > 0.0 && u < 1.0 { d_out * w2[j] * 2.0 * u } else { 0.0 };
        let dt = if t > 0.0 && t < 1.0 { d_out * w2[h + j] * 2.0 * t } else { 0.0 };
        g[b1o + j] += du + dt;
        acc_us[j] = du;
        acc_them[j] = dt;
    }
    for &f in &us[..n] {
        let row = &mut g[f as usize * h..(f as usize + 1) * h];
        for (x, d) in row.iter_mut().zip(acc_us.iter()) { *x += d }
    }
    for &f in &them[..n] {
        let row = &mut g[f as usize * h..(f as usize + 1) * h];
        for (x, d) in row.iter_mut().zip(acc_them.iter()) { *x += d }
    }
    err * err
}

/// Mean loss over a set of positions
pub fn loss(net: &Network, data: &[PackedPosition], wdl: f32) -> f64 {
    let total: f64 = data.par_chunks(4096).map(|chunk| {
        let (mut au, mut at) = (vec![0.0; net.hidden], vec![0.0; net.hidden]);
        let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
        chunk.iter().map(|p| {
            let n = features(p, &net.kings, &mut us, &mut them);
            let e = sigmoid(net.forward(&us[..n], &them[..n], &mut au, &mut at)) - target(p, wdl);
            (e * e) as f64
        }).sum::<f64>()
    }).sum();
    total / data.len().max(1) as f64
}

/// Loads one data file, or several separated by commas (concatenated in that order, so the
/// validation positions come from the end of the last one). Reads in chunks into a vector of the
/// final size, so the peak memory is about the data size rather than twice it.
pub fn load_data(path: &Path) -> Vec<PackedPosition> {
    let paths: Vec<&str> = path.to_str().expect("data path is not UTF-8").split(',').collect();
    let size = |p: &str| fs::metadata(p).unwrap_or_else(|e| panic!("cannot read data file {p}: {e}")).len() as usize;
    let total: usize = paths.iter().map(|p| size(p)).sum();
    let mut data = Vec::with_capacity(total / PackedPosition::SIZE);
    let mut buf = vec![0u8; PackedPosition::SIZE << 21];
    for p in paths {
        let len = size(p);
        assert!(len % PackedPosition::SIZE == 0, "{p}: size is not a multiple of {}", PackedPosition::SIZE);
        let mut file = fs::File::open(p).expect("cannot open data file");
        let mut left = len;
        while left > 0 {
            let n = left.min(buf.len());
            file.read_exact(&mut buf[..n]).expect("cannot read data file");
            data.par_extend(buf[..n].par_chunks_exact(PackedPosition::SIZE).map(PackedPosition::from_bytes));
            left -= n;
        }
    }
    data
}

pub fn train(data_path: &Path, out_dir: &Path, cfg: &Config) {
    let t = Instant::now();
    let data = cut_data(load_data(data_path), cfg.cut);
    let split = data.len() - (data.len() as f32 * cfg.valid) as usize;
    let (train, valid) = data.split_at(split);
    println!("{} positions ({} train, {} validation) loaded in {:.1?}", data.len(), train.len(), valid.len(), t.elapsed());

    let mut net = match &cfg.resume {
        Some(path) => Network::load(Path::new(path)).expect("cannot load checkpoint"),
        None => Network::random(cfg.hidden, cfg.buckets, cfg.kings, cfg.seed),
    };
    let n_params = net.params.len();
    let threads = rayon::current_num_threads();
    let mut grads: Vec<Vec<f32>> = (0..threads).map(|_| vec![0.0; n_params]).collect();
    let (mut m, mut v) = (vec![0.0f32; n_params], vec![0.0f32; n_params]);
    let (beta1, beta2, eps) = (0.9f32, 0.999f32, 1e-8f32);
    let mut step = 0i32;

    fs::create_dir_all(out_dir).unwrap();
    let mut log = fs::OpenOptions::new().create(true).append(true).open(out_dir.join("log.txt")).unwrap();
    let msg = format!("hidden {} buckets {} king buckets {} epochs {} batch {} lr {} -> {} wdl {} wd {} threads {} train {} valid {}",
        net.hidden, net.buckets, net.kings.count, cfg.epochs, cfg.batch, cfg.lr, cfg.lr * cfg.lr_end, cfg.wdl, cfg.weight_decay, threads, train.len(), valid.len());
    println!("{msg}");
    writeln!(log, "{msg}").unwrap();
    let v0 = loss(&net, valid, cfg.wdl);
    println!("initial validation loss {v0:.6}");
    writeln!(log, "initial validation loss {v0}").unwrap();

    let batches_per_epoch = train.len() / cfg.batch;
    assert!(batches_per_epoch > 0, "fewer positions than one batch");
    let total_steps = (batches_per_epoch * cfg.epochs) as f32;
    let mut rng = Rng(cfg.seed ^ 0x5EED);
    let mut order: Vec<u32> = (0..train.len() as u32).collect();
    let mut batch = vec![PackedPosition::default(); cfg.batch];

    for epoch in 1..=cfg.epochs {
        let t = Instant::now();
        // Fisher-Yates shuffle
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i + 1));
        }
        let mut train_loss = 0f64;
        for b in 0..batches_per_epoch {
            for (dst, &i) in batch.iter_mut().zip(&order[b * cfg.batch..(b + 1) * cfg.batch]) {
                *dst = train[i as usize];
            }

            // Gradients: one slice of the batch per thread, each into its own buffer
            let slice = cfg.batch.div_ceil(threads);
            let net_ref = &net;
            train_loss += grads.par_iter_mut().zip(batch.par_chunks(slice)).map(|(g, chunk)| {
                g.fill(0.0);
                let (mut au, mut at) = (vec![0.0; net_ref.hidden], vec![0.0; net_ref.hidden]);
                chunk.iter().map(|p| accumulate(net_ref, p, cfg.wdl, g, &mut au, &mut at) as f64).sum::<f64>()
            }).sum::<f64>();
            let used = batch.len().div_ceil(slice);

            // Sum the thread gradients, then an AdamW step (cosine learning rate decay)
            step += 1;
            let progress = step as f32 / total_steps;
            let lr = cfg.lr * (cfg.lr_end + (1.0 - cfg.lr_end) * 0.5 * (1.0 + (std::f32::consts::PI * progress).cos()));
            let (bc1, bc2) = (1.0 - beta1.powi(step), 1.0 - beta2.powi(step));
            let scale = 1.0 / cfg.batch as f32;
            let wd = cfg.weight_decay;
            let (first, rest) = grads.split_at_mut(1);
            let rest = &rest[..used - 1];
            const CHUNK: usize = 8192;
            net.params.par_chunks_mut(CHUNK).zip(m.par_chunks_mut(CHUNK)).zip(v.par_chunks_mut(CHUNK))
                .zip(first[0].par_chunks_mut(CHUNK)).enumerate()
                .for_each(|(ci, (((p, m), v), g))| {
                    let len = g.len();
                    for other in rest {
                        for (x, y) in g.iter_mut().zip(&other[ci * CHUNK..ci * CHUNK + len]) { *x += y }
                    }
                    for i in 0..p.len() {
                        let gi = g[i] * scale;
                        m[i] = beta1 * m[i] + (1.0 - beta1) * gi;
                        v[i] = beta2 * v[i] + (1.0 - beta2) * gi * gi;
                        let update = (m[i] / bc1) / ((v[i] / bc2).sqrt() + eps);
                        p[i] = (p[i] * (1.0 - lr * wd) - lr * update).clamp(-CLIP, CLIP);
                    }
                });
        }
        let train_loss = train_loss / (batches_per_epoch * cfg.batch) as f64;
        let valid_loss = loss(&net, valid, cfg.wdl);
        let secs = t.elapsed().as_secs_f64();
        let msg = format!("epoch {epoch:3}  train {train_loss:.6}  valid {valid_loss:.6}  {:.0} positions/s  {secs:.0}s",
            (batches_per_epoch * cfg.batch) as f64 / secs);
        println!("{msg}");
        writeln!(log, "{msg}").unwrap();
        net.save(&out_dir.join(format!("epoch-{epoch}.f32"))).unwrap();
        net.quantise().save(&out_dir.join(format!("epoch-{epoch}.nnue"))).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadabra::Position;

    /// The analytic gradient must match a numerical one (central differences; 1% for f32 rounding)
    #[test]
    fn gradient_matches_finite_differences() {
        for kings in ["none", "8"] {
            gradient_matches_with(KingLayout::preset(kings).unwrap());
        }
    }

    fn gradient_matches_with(kings: KingLayout) {
        let fens = ["r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
                    "8/5pk1/6p1/1p1P4/1P3P2/6P1/5K2/2b1B3 b - - 0 40"];
        let positions: Vec<PackedPosition> = fens.iter().zip([150i16, -40]).map(|(f, s)|
            PackedPosition::pack(&Position::from_fen(f).unwrap(), s, 2)).collect();
        let mut net = Network::random(8, 4, kings, 7);
        // Move the hidden layer into SCReLU's sloped region so every path carries gradient
        let b1 = net.b1_offset();
        for j in 0..8 { net.params[b1 + j] = 0.3 + 0.05 * j as f32 }
        let (mut au, mut at) = (vec![0.0; 8], vec![0.0; 8]);
        let total = |net: &Network| -> f64 {
            positions.iter().map(|p| {
                let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
                let n = features(p, &net.kings, &mut us, &mut them);
                let (mut a, mut b) = (vec![0.0; 8], vec![0.0; 8]);
                let e = sigmoid(net.forward(&us[..n], &them[..n], &mut a, &mut b)) - target(p, 0.3);
                (e * e) as f64
            }).sum()
        };
        let mut g = vec![0.0; net.params.len()];
        for p in &positions {
            accumulate(&net, p, 0.3, &mut g, &mut au, &mut at);
        }
        let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
        let n = features(&positions[0], &net.kings, &mut us, &mut them);
        // Parameters on active paths: some input weights, biases, output weights and bias
        let mut check: Vec<usize> = us[..3].iter().chain(&them[..3]).map(|&f| f as usize * 8 + 2).collect();
        // Output weights and biases of both positions' buckets (32 and 11 pieces: buckets 3 and 1 of 4)
        assert_eq!((bucket(n, 4), bucket(11, 4)), (3, 1));
        let (w2, b2) = (net.w2_offset(), net.b2_offset());
        check.extend([b1, b1 + 5, w2 + 48, w2 + 48 + 11, w2 + 16, w2 + 16 + 9, b2 + 3, b2 + 1]);
        for i in check {
            let eps = 1e-3;
            let mut plus = net.clone();
            plus.params[i] += eps;
            let mut minus = net.clone();
            minus.params[i] -= eps;
            let numeric = (total(&plus) - total(&minus)) / (2.0 * eps as f64);
            let analytic = g[i] as f64;
            assert!((numeric - analytic).abs() <= 1e-2 * numeric.abs().max(analytic.abs()).max(1e-2),
                "param {i}: numeric {numeric} analytic {analytic}");
        }
    }
}
