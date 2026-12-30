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
    
    // Self-play training data: datagen <out file> <games> [threads] [nodes] [seed] [network file, or hce]
    // [--syzygy <folder(s)>] [--tb-end] (anywhere after datagen)
    if args.get(1).map(|s| s.as_str()) == Some("datagen") {
        let usage = "usage: cadabra datagen <out file> <games> [threads] [nodes per move] [seed] [network file, or hce] [--syzygy <folder(s)>] [--tb-end]";
        let mut args = args.clone();
        let tb_end = args.iter().any(|a| a == "--tb-end");
        args.retain(|a| a != "--tb-end");
        if let Some(i) = args.iter().position(|a| a == "--syzygy") {
            let path = args.get(i + 1).cloned().expect(usage);
            args.drain(i..i + 2);
            match syzygy::init(&path) {
                Ok(n) if n > 0 => println!("syzygy: tables up to {n} pieces from {path}"),
                Ok(_) => panic!("no Syzygy tables found in {path}"),
                Err(err) => panic!("{err}"),
            }
        }
        let out = args.get(2).expect(usage);
        let games: u64 = args.get(3).and_then(|s| s.parse().ok()).expect(usage);
        let threads = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
        let nodes = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(5000);
        let seed = args.get(6).and_then(|s| s.parse().ok()).unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64
        });
        match args.get(7).map(|s| s.as_str()) {
            None => println!("evaluation: embedded network {DEFAULT_NETWORK}"),
            Some(hce) if hce.eq_ignore_ascii_case("hce") => {
                set_network(None);
                println!("evaluation: handcrafted");
            },
            Some(path) => {
                match Network::load(std::path::Path::new(path)) {
                    Ok(net) => set_network(Some(net)),
                    Err(e) => { eprintln!("{e}"); std::process::exit(1) }
                }
                println!("evaluation: network {path}");
            },
        }
        assert!(!tb_end || syzygy::largest() > 0, "--tb-end needs --syzygy");
        run_datagen(out, games, threads, nodes, seed, tb_end);
        return;
    }

    // Normal engine run
    // Begin accepting commands
    interface_loop();
}