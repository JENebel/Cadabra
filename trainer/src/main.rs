//! Trainer for Cadabra's neural network evaluation (written from scratch: no ML framework).
//!
//!   trainer train <data> <out dir> [options]   Train a network on `cadabra datagen` data
//!   trainer stats <data>                       Summary of a data file
//!   trainer gpu-check <data> [hidden] [buckets] [kings]  Compare the GPU gradient of one batch with the CPU's
//!   trainer eval <net.nnue> <fen>              Evaluate a position with a quantised network
//!   trainer eval <net.f32> <fen>               ... or with a float checkpoint
//!   trainer wdl <data> <net in> <net out> [max positions]  Fit the win/draw/loss model and append it

mod gpu;
mod network;
mod train;
mod wdl;

use std::path::Path;

use cadabra::{PackedPosition, Position};
use network::*;
use train::*;

fn usage() -> ! {
    eprintln!("Usage:");
    eprintln!("  trainer train <data> <out dir> [--hidden 512] [--buckets 8] [--epochs 20] [--batch 16384] [--lr 0.001]");
    eprintln!("                [--lr-end 0.01] [--wdl 0.3] [--wd 0.01] [--valid 0.01] [--seed 1] [--resume ckpt.f32]");
    eprintln!("                [--kings none|mirror|4|8|16] [--gpu]  (king bucket layout; train on the GPU through Vulkan)");
    eprintln!("                [--adjudicate CP] [--tb-draw-keep N]  (leave out positions as if games had ended earlier:");
    eprintln!("                 4 positions in a row at |score| >= CP; N positions after the first drawn one with <= 5 pieces)");
    eprintln!("  trainer gpu-check <data> [hidden] [buckets] [kings]");
    eprintln!("  trainer stats <data> [--adjudicate CP] [--tb-draw-keep N]");
    eprintln!("  trainer eval <net.nnue|net.f32> <fen>");
    eprintln!("  trainer wdl <data> <net in> <net out> [max positions]  (data scored by that net's searches)");
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("train") if args.len() >= 4 => {
            let mut cfg = Config {
                hidden: 512, buckets: 8, kings: KingLayout::NONE, epochs: 20, batch: 16384, lr: 0.001, lr_end: 0.01, wdl: 0.3,
                weight_decay: 0.01, valid: 0.01, seed: 1, resume: None, gpu: false, cut: Cut::default(),
            };
            let mut i = 4;
            while i < args.len() {
                if args[i] == "--gpu" {
                    cfg.gpu = true;
                    i += 1;
                    continue
                }
                let value = args.get(i + 1).unwrap_or_else(|| usage());
                let num = || value.parse::<f64>().unwrap_or_else(|_| usage());
                match args[i].as_str() {
                    "--hidden" => cfg.hidden = num() as usize,
                    "--buckets" => cfg.buckets = (num() as usize).clamp(1, 8),
                    "--epochs" => cfg.epochs = num() as usize,
                    "--batch" => cfg.batch = num() as usize,
                    "--lr" => cfg.lr = num() as f32,
                    "--lr-end" => cfg.lr_end = num() as f32,
                    "--wdl" => cfg.wdl = num() as f32,
                    "--wd" => cfg.weight_decay = num() as f32,
                    "--valid" => cfg.valid = num() as f32,
                    "--seed" => cfg.seed = num() as u64,
                    "--resume" => cfg.resume = Some(value.clone()),
                    "--kings" => cfg.kings = KingLayout::preset(value).unwrap_or_else(|| usage()),
                    "--adjudicate" => cfg.cut.adjudicate = num() as i16,
                    "--tb-draw-keep" => cfg.cut.tb_draw_keep = Some(num() as usize),
                    _ => usage(),
                }
                i += 2;
            }
            if cfg.gpu {
                gpu::train_gpu(Path::new(&args[2]), Path::new(&args[3]), &cfg);
            } else {
                train(Path::new(&args[2]), Path::new(&args[3]), &cfg);
            }
        }
        Some("wdl") if args.len() >= 5 => {
            let max = args.get(5).map(|m| m.parse().unwrap_or_else(|_| usage())).unwrap_or(usize::MAX);
            let c = wdl::fit(Path::new(&args[2]), max);
            wdl::show(&c);
            wdl::write(Path::new(&args[3]), Path::new(&args[4]), &c);
            println!("written {}", args[4]);
        }
        Some("stats") if args.len() >= 3 => {
            let mut cut = Cut::default();
            for pair in args[3..].chunks(2) {
                let num = || pair.get(1).and_then(|v| v.parse::<f64>().ok()).unwrap_or_else(|| usage());
                match pair[0].as_str() {
                    "--adjudicate" => cut.adjudicate = num() as i16,
                    "--tb-draw-keep" => cut.tb_draw_keep = Some(num() as usize),
                    _ => usage(),
                }
            }
            stats(Path::new(&args[2]), cut)
        }
        Some("gpu-check") if args.len() >= 3 => {
            let hidden = args.get(3).map(|h| h.parse().unwrap_or_else(|_| usage())).unwrap_or(512);
            let buckets = args.get(4).map(|b| b.parse().unwrap_or_else(|_| usage())).unwrap_or(8);
            let kings = args.get(5).map(|k| KingLayout::preset(k).unwrap_or_else(|| usage())).unwrap_or(KingLayout::NONE);
            gpu_check(Path::new(&args[2]), hidden, buckets, kings);
        }
        Some("eval") if args.len() >= 4 => {
            let fen = args[3..].join(" ");
            let pos = Position::from_fen(&fen).unwrap_or_else(|e| { eprintln!("bad FEN: {e}"); std::process::exit(1) });
            let packed = PackedPosition::pack(&pos, 0, 1);
            let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
            let path = Path::new(&args[2]);
            if let Ok(net) = QuantisedNetwork::load(path) {
                let n = features(&packed, &net.kings, &mut us, &mut them);
                println!("{} cp (side to move, quantised)", net.evaluate(&us[..n], &them[..n]));
            } else {
                let net = Network::load(path).expect("not a network file");
                let n = features(&packed, &net.kings, &mut us, &mut them);
                let (mut au, mut at) = (vec![0.0; net.hidden], vec![0.0; net.hidden]);
                let out = net.forward(&us[..n], &them[..n], &mut au, &mut at);
                println!("{:.1} cp (side to move, float); quantised {} cp", out * SCALE, net.quantise().evaluate(&us[..n], &them[..n]));
            }
        }
        _ => usage(),
    }
}

fn stats(path: &Path, cut: Cut) {
    let data = cut_data(load_data(path), cut);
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

/// The GPU gradient and loss of one batch must match the CPU's (up to summation order)
fn gpu_check(path: &Path, hidden: usize, buckets: usize, kings: KingLayout) {
    let data = load_data(path);
    let batch = 16384.min(data.len() / 256 * 256);
    let positions = &data[..batch];
    let mut net = Network::random(hidden, buckets, kings, 3);
    // Hidden biases into SCReLU's sloped region, so most paths carry gradient
    let b1 = net.b1_offset();
    for j in 0..hidden { net.params[b1 + j] = 0.2 + 0.6 * (j as f32 / hidden as f32) }
    let gpu = gpu::Gpu::new(&net, batch, 1);
    println!("GPU: {}", gpu.name);
    let (gpu_grad, gpu_loss) = gpu.gradient(positions, 0.3);
    let mut cpu_grad = vec![0.0f32; net.params.len()];
    let (mut au, mut at) = (vec![0.0; hidden], vec![0.0; hidden]);
    let cpu_loss: f64 = positions.iter().map(|p| accumulate(&net, p, 0.3, &mut cpu_grad, &mut au, &mut at) as f64).sum();
    let parts = [("w1", 0, net.b1_offset()), ("b1", net.b1_offset(), net.w2_offset()), ("w2", net.w2_offset(), net.b2_offset()), ("b2", net.b2_offset(), net.params.len())];
    let mut worst = 0f64;
    for (name, a, b) in parts {
        let scale = cpu_grad[a..b].iter().map(|x| x.abs() as f64).fold(0.0, f64::max).max(1e-12);
        let diff = cpu_grad[a..b].iter().zip(&gpu_grad[a..b]).map(|(x, y)| (x - y).abs() as f64).fold(0.0, f64::max);
        println!("{name}: max |grad| {scale:.6e}, max |cpu - gpu| {diff:.3e} ({:.2e} relative)", diff / scale);
        worst = worst.max(diff / scale);
    }
    println!("loss: cpu {:.6} gpu {:.6} (mean over {batch})", cpu_loss / batch as f64, gpu_loss / batch as f64);
    let ok = worst < 1e-4 && ((cpu_loss - gpu_loss) / cpu_loss).abs() < 1e-4;
    println!("{}", if ok { "OK" } else { "MISMATCH" });
    if !ok { std::process::exit(1) }
}
