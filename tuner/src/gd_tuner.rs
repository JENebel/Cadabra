//! Gradient-descent Texel tuner.
//!
//! The evaluation is linear in its weights (apart from integer truncation), so each
//! position is turned once into a sparse feature vector: the coefficient of every weight,
//! measured by evaluating with that single weight set. The Texel loss
//! `mean((result - sigmoid(K * eval / 400))^2)` is then minimised with Adam over all
//! weights at once, which takes seconds per pass instead of re-running the evaluator
//! for every single-weight change.

use std::{fs::File, io::{BufRead, BufReader, Write}, path::Path, time::Instant};

use cadabra::{Color, Position, WeightArray, WEIGHT_COUNT};
use rayon::prelude::*;

use crate::tuner_evaluator::TunerEvaluator;

/// Probe value used to measure each weight's coefficient
const PROBE: i16 = 512;

pub struct Sample {
    result: f32,
    /// Evaluation with all tunable weights at zero (the fixed pawn material), white's view
    base: f32,
    features: Vec<(u16, f32)>,
}

/// White-relative static evaluation
fn eval_white(pos: &Position, ev: TunerEvaluator) -> i32 {
    let e = pos.evaluate(ev) as i32;
    if pos.active_color == Color::White { e } else { -e }
}

fn extract(pos: &Position, result: f32) -> Sample {
    let zero = TunerEvaluator::from_weights([0; WEIGHT_COUNT]);
    let base = eval_white(pos, zero);
    let mut features = Vec::new();
    let mut w = [0i16; WEIGHT_COUNT];
    for i in 0..WEIGHT_COUNT {
        w[i] = PROBE;
        let e = eval_white(pos, TunerEvaluator::from_weights(w));
        w[i] = 0;
        let c = (e - base) as f32 / PROBE as f32;
        if c != 0.0 {
            features.push((i as u16, c));
        }
    }
    Sample { result, base: base as f32, features }
}

/// Reads lines of the form `[1]<fen>`, `[0]<fen>` or `[½]<fen>` (white's result)
pub fn load(path: &Path) -> Vec<(f32, Position)> {
    let lines: Vec<String> = BufReader::new(File::open(path).expect("open data file"))
        .lines().map(|l| l.unwrap()).filter(|l| !l.trim().is_empty()).collect();
    lines.par_iter().filter_map(|line| {
        let (result, fen) = line.split_once(']')?;
        let r = match result.trim_start_matches('[') {
            "1" => 1.0,
            "0" => 0.0,
            "½" | "0.5" => 0.5,
            _ => return None,
        };
        Position::from_fen(fen).ok().map(|p| (r, p))
    }).collect()
}

fn predict(s: &Sample, w: &[f64]) -> f64 {
    s.base as f64 + s.features.iter().map(|&(i, c)| c as f64 * w[i as usize]).sum::<f64>()
}

fn sigmoid(e: f64, k: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf(-k * e / 400.0))
}

fn mse(samples: &[Sample], w: &[f64], k: f64) -> f64 {
    samples.par_iter().map(|s| {
        let d = s.result as f64 - sigmoid(predict(s, w), k);
        d * d
    }).sum::<f64>() / samples.len() as f64
}

fn find_k(samples: &[Sample], w: &[f64]) -> f64 {
    // Golden-section search on [0.1, 4]
    let (mut a, mut b) = (0.1f64, 4.0f64);
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..40 {
        let c = b - g * (b - a);
        let d = a + g * (b - a);
        if mse(samples, w, c) < mse(samples, w, d) { b = d } else { a = c }
    }
    (a + b) / 2.0
}

fn gradient(samples: &[Sample], w: &[f64], k: f64) -> Vec<f64> {
    let n = samples.len() as f64;
    let ln10 = std::f64::consts::LN_10;
    samples.par_iter().fold(|| vec![0f64; WEIGHT_COUNT], |mut g, s| {
        let sg = sigmoid(predict(s, w), k);
        // d/dw (r - sg)^2 = -2 (r - sg) * sg (1 - sg) * k ln10 / 400 * c
        let f = -2.0 * (s.result as f64 - sg) * sg * (1.0 - sg) * k * ln10 / 400.0;
        for &(i, c) in &s.features {
            g[i as usize] += f * c as f64;
        }
        g
    }).reduce(|| vec![0f64; WEIGHT_COUNT], |mut a, b| {
        for (x, y) in a.iter_mut().zip(b) { *x += y }
        a
    }).into_iter().map(|x| x / n).collect()
}

/// Weights whose feature appears in fewer training positions than this are left untouched
const MIN_FEATURE_COUNT: usize = 500;

pub fn tune(data: &Path, out_dir: &Path, epochs: usize, lr: f64, l2: f64) {
    let t = Instant::now();
    let mut positions = load(data);
    println!("Loaded {} positions in {:.1?}", positions.len(), t.elapsed());

    // Deterministic shuffle, then hold out 5% for validation
    fastrand::seed(12345);
    fastrand::shuffle(&mut positions);

    let check: Vec<(f32, Position)> = positions.iter().take(2000).copied().collect();

    let t = Instant::now();
    let samples: Vec<Sample> = positions.par_iter().map(|(r, p)| extract(p, *r)).collect();
    drop(positions);
    let avg = samples.iter().map(|s| s.features.len()).sum::<usize>() as f64 / samples.len() as f64;
    println!("Extracted features in {:.1?} ({avg:.1} non-zero per position)", t.elapsed());

    // Validation: positions from held-out games if available, else a random 5% of positions
    // (which overestimates generalisation, since positions of one game are correlated)
    let vpath = crate::valid_path(data);
    let held_out: Vec<Sample>;
    let (valid, train): (&[Sample], &[Sample]) = if vpath.exists() {
        held_out = load(&vpath).par_iter().map(|(r, p)| extract(p, *r)).collect();
        println!("Validating on {} positions from held-out games", held_out.len());
        (&held_out, &samples)
    } else {
        println!("No {} found, validating on a random 5% of positions", vpath.display());
        samples.split_at(samples.len() / 20)
    };

    let initial: WeightArray = TunerEvaluator::default().get_weights();
    let mut w: Vec<f64> = initial.iter().map(|&x| x as f64).collect();
    let w0 = w.clone();

    // Rarely seen features (e.g. pieces on unusual squares) only add noise
    let mut counts = vec![0usize; WEIGHT_COUNT];
    for s in train {
        for &(i, _) in &s.features {
            counts[i as usize] += 1;
        }
    }
    let frozen: Vec<bool> = counts.iter().map(|&c| c < MIN_FEATURE_COUNT).collect();
    println!("Frozen {} of {WEIGHT_COUNT} weights (seen in < {MIN_FEATURE_COUNT} positions), L2 {l2}", frozen.iter().filter(|&&f| f).count());

    // Sanity check: the linear model must reproduce the real evaluation
    let mut max_err = 0f64;
    let mut worst = String::new();
    for (r, p) in &check {
        let s = extract(p, *r);
        let real = eval_white(p, TunerEvaluator::default()) as f64;
        let err = (predict(&s, &w) - real).abs();
        if err > max_err {
            max_err = err;
            worst = p.fen_string();
        }
    }
    println!("Worst position: {worst}");
    println!("Linear model check: max |model - eval| = {max_err:.2} cp over {} positions", check.len());

    let k = find_k(train, &w);
    println!("K = {k:.4}");
    let e0 = mse(train, &w, k);
    let v0 = mse(valid, &w, k);
    println!("Initial: train {e0:.6}  valid {v0:.6}");

    std::fs::create_dir_all(out_dir).unwrap();
    let mut log = File::create(out_dir.join("log.txt")).unwrap();
    writeln!(log, "positions {} K {k} initial train {e0} valid {v0}", samples.len()).unwrap();

    // Adam
    let (b1, b2, eps) = (0.9, 0.999, 1e-8);
    let mut m = vec![0f64; WEIGHT_COUNT];
    let mut v = vec![0f64; WEIGHT_COUNT];
    let mut best_valid = v0;
    let mut best_w = w.clone();
    let t = Instant::now();
    for epoch in 1..=epochs {
        let g = gradient(train, &w, k);
        for i in 0..WEIGHT_COUNT {
            if frozen[i] {
                continue
            }
            // L2 pull towards the starting weights (scaled per 100 cp)
            let g_i = g[i] + l2 * (w[i] - w0[i]) / 10000.0;
            m[i] = b1 * m[i] + (1.0 - b1) * g_i;
            v[i] = b2 * v[i] + (1.0 - b2) * g_i * g_i;
            let mh = m[i] / (1.0 - b1.powi(epoch as i32));
            let vh = v[i] / (1.0 - b2.powi(epoch as i32));
            w[i] -= lr * mh / (vh.sqrt() + eps);
        }

        if epoch % 50 == 0 || epoch == epochs {
            let tr = mse(train, &w, k);
            let va = mse(valid, &w, k);
            if va < best_valid {
                best_valid = va;
                best_w = w.clone();
            }
            let line = format!("epoch {epoch:5}  train {tr:.6}  valid {va:.6}  ({:.0?})", t.elapsed());
            println!("{line}");
            writeln!(log, "{line}").unwrap();
        }
    }

    let rounded: WeightArray = best_w.iter().map(|&x| x.round().clamp(-30000.0, 30000.0) as i16)
        .collect::<Vec<_>>().try_into().unwrap();
    let final_valid = mse(valid, &rounded.iter().map(|&x| x as f64).collect::<Vec<_>>(), k);
    println!("Best valid {best_valid:.6} (rounded {final_valid:.6}), initial {v0:.6}");
    writeln!(log, "best valid {best_valid} rounded {final_valid}").unwrap();

    let mut f = File::create(out_dir.join("eval_consts.rs")).unwrap();
    write!(f, "{}", TunerEvaluator::from_weights(rounded)).unwrap();
    println!("Wrote {}", out_dir.join("eval_consts.rs").display());
}

/// Debug: compare the linear model against the real evaluation for one position
pub fn check_linear(fen: &str) {
    let pos = Position::from_fen(fen).unwrap();
    let s = extract(&pos, 0.5);
    let initial: WeightArray = TunerEvaluator::default().get_weights();
    let w: Vec<f64> = initial.iter().map(|&x| x as f64).collect();
    let real = eval_white(&pos, TunerEvaluator::default());
    let real_rt = eval_white(&pos, TunerEvaluator::from_weights(initial));
    println!("real {real}  real(roundtrip) {real_rt}  base {}  model {:.2}", s.base, predict(&s, &w));
    // Additivity test: eval(a + b) vs eval(a) + eval(b) - base for pairs of present features
    let zero = [0i16; WEIGHT_COUNT];
    for &(i, c) in s.features.iter().take(60) {
        let mut a = zero; a[i as usize] = initial[i as usize];
        let e = eval_white(&pos, TunerEvaluator::from_weights(a)) as f64 - s.base as f64;
        let lin = c as f64 * initial[i as usize] as f64;
        if (e - lin).abs() > 1.5 {
            println!("weight {i}: coef {c}  w {}  eval-delta {e}  linear {lin}", initial[i as usize]);
        }
    }
}
