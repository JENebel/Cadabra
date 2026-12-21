use std::env;

use cadabra::*;

fn main() {    
    let args: Vec<String> = env::args().collect();

    println!("{} {} by {}", PKG_NAME, PKG_VERSION, PKG_AUTHORS);

    // Benchmarking
    if args.contains(&"bench".to_string()) {
        run_bench(args.contains(&"save".to_string()));
        return;
    }
    
    // Self-play training data: datagen <out file> <games> [threads] [nodes] [seed]
    if args.get(1).map(|s| s.as_str()) == Some("datagen") {
        let usage = "usage: cadabra datagen <out file> <games> [threads] [nodes per move] [seed]";
        let out = args.get(2).expect(usage);
        let games: u64 = args.get(3).and_then(|s| s.parse().ok()).expect(usage);
        let threads = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
        let nodes = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(5000);
        let seed = args.get(6).and_then(|s| s.parse().ok()).unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64
        });
        run_datagen(out, games, threads, nodes, seed);
        return;
    }

    // Normal engine run
    // Begin accepting commands
    interface_loop();
}