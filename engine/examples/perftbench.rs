//! Fixed perft workload for measuring move generation + make_move speed (use with perf stat).
use cadabra::*;
use std::time::Instant;
fn main() {
    let cases = [
        ("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1", 6, 119060324u64),
        ("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", 5, 193690690),
        ("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1", 7, 178633661),
        ("r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1", 5, 15833292),
    ];
    let t = Instant::now();
    let mut total = 0;
    for (fen, depth, expected) in cases {
        let n = Position::from_fen(fen).unwrap().perft::<false>(depth);
        assert_eq!(n, expected, "perft mismatch for {fen}");
        total += n;
    }
    let s = t.elapsed().as_secs_f64();
    println!("{total} nodes in {s:.2} s = {:.1} Mnps", total as f64 / s / 1e6);
}
