mod gd_tuner;
mod pgn_to_fen;
mod tuner_evaluator;

use std::path::PathBuf;

pub use pgn_to_fen::*;

fn usage() -> ! {
    eprintln!("Usage:");
    eprintln!("  tuner extract <out.fen> <games.pgn>...   Extract quiet, labelled positions");
    eprintln!("  tuner tune <data.fen> <out_dir> [epochs] [lr] [l2]   Gradient-descent Texel tuning");
    eprintln!("  tuner checklin <fen>                      Check that the evaluation is linear in its weights");
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("extract") if args.len() >= 4 => {
            let pgns: Vec<PathBuf> = args[3..].iter().map(PathBuf::from).collect();
            generate_fen_from_pgns(&pgns, PathBuf::from(&args[2]));
        }
        Some("tune") if args.len() >= 4 => {
            let epochs = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(2000);
            let lr = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(1.0);
            let l2 = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            gd_tuner::tune(&PathBuf::from(&args[2]), &PathBuf::from(&args[3]), epochs, lr, l2);
        }
        Some("checklin") if args.len() >= 3 => gd_tuner::check_linear(&args[2..].join(" ")),
        _ => usage(),
    }
}
