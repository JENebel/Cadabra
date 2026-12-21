//mod texel_tuner;
mod pgn_to_fen;
mod tuner_evaluator;
mod evolution_tuner;
mod simulator;

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(evolution_tuner::tune());
}