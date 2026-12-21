//! Trainer for Cadabra's neural network evaluation (written from scratch: no ML framework).
//!
//!   trainer train <data> <out dir> [options]   Train a network on `cadabra datagen` data
//!   trainer stats <data>                       Summary of a data file
//!   trainer eval <net.nnue> <fen>              Evaluate a position with a quantised network
//!   trainer eval <net.f32> <fen>               ... or with a float checkpoint

mod network;
mod train;

use std::path::Path;

use cadabra::{PackedPosition, Position};
use network::*;
use train::*;

fn usage() -> ! {
    eprintln!("Usage:");
    eprintln!("  trainer train <data> <out dir> [--hidden 256] [--epochs 20] [--batch 16384] [--lr 0.001]");
    eprintln!("                [--lr-end 0.01] [--wdl 0.3] [--wd 0.01] [--valid 0.01] [--seed 1] [--resume ckpt.f32]");
    eprintln!("  trainer stats <data>");
    eprintln!("  trainer eval <net.nnue|net.f32> <fen>");
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("train") if args.len() >= 4 => {
            let mut cfg = Config {
                hidden: 256, epochs: 20, batch: 16384, lr: 0.001, lr_end: 0.01, wdl: 0.3,
                weight_decay: 0.01, valid: 0.01, seed: 1, resume: None,
            };
            let mut i = 4;
            while i < args.len() {
                let value = args.get(i + 1).unwrap_or_else(|| usage());
                let num = || value.parse::<f64>().unwrap_or_else(|_| usage());
                match args[i].as_str() {
                    "--hidden" => cfg.hidden = num() as usize,
                    "--epochs" => cfg.epochs = num() as usize,
                    "--batch" => cfg.batch = num() as usize,
                    "--lr" => cfg.lr = num() as f32,
                    "--lr-end" => cfg.lr_end = num() as f32,
                    "--wdl" => cfg.wdl = num() as f32,
                    "--wd" => cfg.weight_decay = num() as f32,
                    "--valid" => cfg.valid = num() as f32,
                    "--seed" => cfg.seed = num() as u64,
                    "--resume" => cfg.resume = Some(value.clone()),
                    _ => usage(),
                }
                i += 2;
            }
            train(Path::new(&args[2]), Path::new(&args[3]), &cfg);
        }
        Some("stats") if args.len() == 3 => stats(Path::new(&args[2])),
        Some("eval") if args.len() >= 4 => {
            let fen = args[3..].join(" ");
            let pos = Position::from_fen(&fen).unwrap_or_else(|e| { eprintln!("bad FEN: {e}"); std::process::exit(1) });
            let packed = PackedPosition::pack(&pos, 0, 1);
            let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
            let n = features(&packed, &mut us, &mut them);
            let path = Path::new(&args[2]);
            if let Ok(net) = QuantisedNetwork::load(path) {
                println!("{} cp (side to move, quantised)", net.evaluate(&us[..n], &them[..n]));
            } else {
                let net = Network::load(path).expect("not a network file");
                let (mut au, mut at) = (vec![0.0; net.hidden], vec![0.0; net.hidden]);
                let out = net.forward(&us[..n], &them[..n], &mut au, &mut at);
                println!("{:.1} cp (side to move, float); quantised {} cp", out * SCALE, net.quantise().evaluate(&us[..n], &them[..n]));
            }
        }
        _ => usage(),
    }
}

fn stats(path: &Path) {
    let data = load_data(path);
    let mut results = [0usize; 3];
    let mut abs_score = 0f64;
    let mut buckets = [0usize; 6];
    for p in &data {
        results[p.result as usize] += 1;
        abs_score += (p.score as f64).abs();
        let b = match p.score.abs() { 0..=50 => 0, 51..=100 => 1, 101..=200 => 2, 201..=400 => 3, 401..=1000 => 4, _ => 5 };
        buckets[b] += 1;
    }
    let n = data.len().max(1) as f64;
    println!("{} positions", data.len());
    println!("results (white's view): win {:.1}%  draw {:.1}%  loss {:.1}%",
        100.0 * results[2] as f64 / n, 100.0 * results[1] as f64 / n, 100.0 * results[0] as f64 / n);
    println!("mean |score| {:.0} cp", abs_score / n);
    for (label, c) in ["0-50", "51-100", "101-200", "201-400", "401-1000", ">1000"].iter().zip(buckets) {
        println!("  |score| {label:>9}: {:5.1}%", 100.0 * c as f64 / n);
    }
}
