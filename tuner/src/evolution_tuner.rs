use std::{io::{stdout, Write}, time::{Duration, Instant}};
use cadabra::{Game, SearchArgs, Settings, WeightArray, GameResult};
use futures::future::join_all;

use tokio::{task, time::{self}};

use crate::tuner_evaluator::TunerEvaluator;

const POPULATION_SIZE: usize = 100;
const SURVIVORS: usize = 15;
const MUTATION_RATE: f64 = 0.005;
const MUTATION_SIZE: f64 = 5.;

const GENERATIONS: usize = 600;

/// How many games opponents each player faces at minimum
const GAMES: usize = 1000;


pub async fn tune() {
    eval_against_default([320, 360, 520, -32, 320, 360, 520, 1000, 0, 0, -12, 6, 0, 0, 0, 13, 75, 100, 100, 10, 100, -1, 75, -10, 3, 10, 30, 30, 60, -15, 30, -20, -10, 10, 30, 20, 25, 53, 10, -25, 15, -8, 0, 10, 53, 5, 10, -25, -25, -5, -32, 0, 5, 29, 30, 36, -5, 0, -20, -25, -15, -9, 40, 20, -27, -11, 0, 7, 0, 13, 0, 0, 0, 0, -15, 0, 0, 0, 1, 0, 150, 678, 150, 150, -25, 150, 150, 2, 100, 100, 75, 60, 142, 50, 158, 85, 30, 25, 15, -1, 0, 26, -16, -8, 15, 31, -5, -10, -10, -10, 5, -27, 17, 10, -5, 0, 7, 36, -13, -10, 45, 10, -19, 15, 0, 0, 0, -12, 19, 24, 0, -15, 0, -16, 0, 35, -16, -150, -49, -50, 126, -100, -15, -186, -75, -20, -2, 83, 76, 125, 10, -20, -50, 60, 40, 323, 80, 100, 75, 40, -10, -14, 20, 102, 35, -31, 20, 54, -15, 5, 15, 15, 30, 20, -6, -10, -28, -10, 10, -28, 99, 20, 25, -15, -7, -50, -10, -6, 0, -1, -15, -35, -100, -20, -102, -20, -20, -8, -20, -25, -60, -40, -6, -30, -56, -26, -60, -192, -25, -20, -25, 0, -28, 16, -25, -50, -25, -20, -13, 10, 0, -1, -20, -50, -5, -4, 20, 20, 57, 10, 10, -20, -9, -5, 15, 25, 15, 59, 5, -10, -25, -5, 0, 15, -17, -2, -10, -20, -40, -20, -10, 25, -3, -20, -25, -45, -30, -17, -25, -29, -24, -20, -50, -31, -24, 15, -80, -40, -25, -40, 23, -10, -25, 37, -20, -21, 30, 60, 69, -50, -15, 40, 45, 85, 35, 50, 40, 0, -21, 5, 20, 116, 97, 85, 34, 0, -13, 15, 15, 25, 82, 15, 23, 5, 0, 15, 15, 15, 15, 25, 15, 10, 5, 15, 15, 0, 22, 20, 35, 0, -35, -23, -15, -20, -15, -10, 2, -20, -15, -9, -11, -10, -10, -10, -15, -25, -10, -5, 75, -10, -1, -15, -5, -19, 0, -10, -35, 0, -24, 5, 0, 5, -5, 10, 50, -28, 15, 10, 5, 0, 32, 5, 15, 20, 10, 60, -5, -14, -2, -14, 10, 10, 15, 5, 1, -22, -15, -15, -10, -12, 5, -16, -15, -30, -25, -10, -25, -5, -11, -15, -5, -3, 30, 40, 30, 50, 133, 10, 30, -33, 30, 76, 60, 60, 80, 64, 24, 44, 22, 20, 84, 35, 41, 45, 60, 15, -14, -10, 15, 25, 25, 35, -10, -2, -35, -65, -10, 0, 10, -5, 5, -25, -45, -25, -3, -29, 5, 0, -5, -35, -45, -1, -20, -14, 0, 10, -5, -10, -20, -15, 1, 38, 25, 5, -30, -16, 15, 10, 20, 15, 10, -11, 10, 49, 10, 15, 15, -21, -5, 5, 147, 11, -7, -29, 21, -17, 12, -5, -35, -6, 5, 5, 47, -1, 29, 0, 0, 0, 44, 5, 33, 5, -5, -2, 1, -10, -5, -1, -5, -7, 13, -10, -10, -15, -5, -5, 0, 0, -12, -10, -10, -4, -10, -23, 0, 0, -5, -15, 5, -20, -30, 0, 30, 10, 130, 45, -2, 45, -25, -29, -5, 0, -15, 60, 30, 288, -20, -20, 10, 10, -26, 55, 50, 126, -1, -30, -15, -11, 0, 15, 0, 0, -5, -25, -10, -10, 0, -5, 5, -5, -15, 0, -7, 21, -5, 0, 32, 5, -35, -10, -21, 21, -2, -9, -5, 0, 0, -28, -34, 10, -3, -62, -30, -50, -10, 20, 20, 30, 30, 20, 10, 20, -20, 20, 30, 40, 60, 25, -10, 0, -20, 46, 10, 50, 50, -10, -2, 28, 35, -33, 25, 45, 60, 96, -2, -33, -20, 81, 20, 231, 30, 35, -10, 25, -9, -5, 15, 5, 35, 15, 10, -27, -8, -25, -30, -15, -15, -40, -35, -30, -22, -32, -35, -31, -5, -30, -23, -40, -126, 25, 15, -15, 27, -35, -6, 15, 61, 0, -20, -18, -10, -5, -40, -30, -10, 25, 0, -15, -11, 5, -1, -20, -20, -20, -10, -4, -30, -25, -15, -40, -50, 0, -30, -40, -45, -45, -13, -12, -3, -15, -20, -45, -45, -29, -15, -20, 0, 5, -30, -11, -1, -15, 42, -8, -15, 35, -5, -55, -16, -30, 25, 15, -136, -101, -20, -29, -18, 15, 5, -26, -10, -3, 15, 15, 15, -4, -3, -10, 10, 15, -40, 15, 20, -13, -14, 15, -10, -1, -20, 51, -2, 35, 74, 5, -17, -2, -5, 25, 25, 54, 10, -10, -53, -5, -12, 20, 25, 15, 10, -16, -30, -3, 5, 15, 15, 5, -5, -35, -55, -35, -20, -10, -30, -15, -25, -45, 10, 33, 0, 10, 88, 50, 75, 100, -6, 200, 10, -6, 5, 1, 1, 1, 1, 5, 1, 1, 1, -14])
    .await;

    return;
    let before = Instant::now();
    
    let mut population = reproduce(&vec![TunerEvaluator::default().get_weights()]);
    let mut survivors = vec![];

    println!("Initial weights: {:?}", TunerEvaluator::default().get_weights());

    for i in 0..GENERATIONS {
        println!("Running Generation {}", i + 1);
        let before = Instant::now();
        survivors = run_generation(population).await;
        population = reproduce(&survivors);
        println!("Finished Generation {} in {} s", i + 1, before.elapsed().as_secs_f32());
    }

    println!("Final weights: {:?}", survivors[0]);

    println!("Evaluating best against default");

    eval_against_default(survivors[0]).await;

    println!("Done in {:?}", before.elapsed());
}

fn reproduce(survivors: &Vec<WeightArray>) -> Vec<WeightArray> {
    // Reproduce up to the population size, and mutate
    let mut new_population = survivors.clone();
    for i in 0..POPULATION_SIZE {
        let parent = survivors[i % survivors.len()].clone();
        let mut child = parent.clone();
        for j in 0..child.len() {
            if fastrand::f64() < MUTATION_RATE {
                let mut change = child[j] as f64 + (1. + fastrand::f64() * MUTATION_SIZE).powf(2.);
                if fastrand::bool() {
                    change = -change;
                }
                //println!("Mutating weight {} from {} to {}", j, child[j], new);
                child[j] = (child[j] as f64 + change) as i16;
            }
        }
        new_population.push(child);
    }

    new_population.push(TunerEvaluator::default().get_weights()); // Always include the initial weights

    fastrand::shuffle(new_population[..].as_mut());

    new_population
}

async fn run_generation(population: Vec<WeightArray>) -> Vec<WeightArray> {
    // Plan matches
    let mut match_counts = vec![0.; POPULATION_SIZE];
    let mut tasks = Vec::new();
    for i in 0..POPULATION_SIZE {
        let p1 = population[i].clone();
        for _ in 0..GAMES {
            let j = fastrand::usize(0..POPULATION_SIZE);
            let p2 = population[j].clone();
            tasks.push(task::spawn(duel(i, j, p1, p2)));
            tasks.push(task::spawn(duel(j, i, p2, p1)));
            match_counts[i] += 1.;
            match_counts[j] += 1.;
        }
    }

    //println!("Running {} games", tasks.len());
    
    let results = join_all(tasks).await.into_iter().map(|r| match r {
        Ok(e) => e,
        Err(err) => {
            println!("Error: {:?}", err);
            panic!();
        }
    }).collect::<Vec<_>>();
    let mut scores = vec![0f64; POPULATION_SIZE];
    for (a, b, res) in results {
        scores[a] += res.to_f64() / match_counts[a];
        scores[b] -= res.to_f64() / match_counts[b];
    }

    // Find the best survivors. 
    // Inefficient copilot solution.
    // TODO
    let mut survivors = Vec::new();
    for _ in 0..SURVIVORS {
        let mut best = 0;
        for j in 1..POPULATION_SIZE {
            if scores[j] > scores[best] {
                best = j;
            }
        }
        survivors.push(population[best].clone());
        scores[best] = std::f64::MIN;
    }

    survivors
}

async fn duel(a: usize, b: usize, a_weights: WeightArray, b_weights: WeightArray) -> (usize, usize, GameResult) {
    let evaluator_a = TunerEvaluator::from_weights(a_weights);
    let evaluator_b = TunerEvaluator::from_weights(b_weights);

    let mut pos = cadabra::Position::start_pos();
    let mut a_time: i128 = 2000;
    let mut b_time: i128 = a_time;
    while pos.get_game_result().is_none() {
        let time_left = match pos.active_color {
            cadabra::Color::White => a_time,
            cadabra::Color::Black => b_time,
        };

        if time_left <= 0 {
            return match pos.active_color {
                cadabra::Color::White => (a, b, GameResult::Black),
                cadabra::Color::Black => (a, b, GameResult::White),
            };
        }

        let (eval, args) = match pos.active_color {
            cadabra::Color::White => (
                evaluator_a,
                SearchArgs::new(None, false, false, Some(a_time as u128), None, None, None, None).unwrap(),
            ),
            cadabra::Color::Black => (
                evaluator_b,
                SearchArgs::new(None, false, false, Some(b_time as u128), None, None, None, None).unwrap(),
            ),
        };
        let search = cadabra::Search::new(Settings::default());

        let before = Instant::now();
        let handle = task::spawn(async move {
            search.start(Game::new(pos.clone()), args, false, eval)
        });

        let timeout_duration = Duration::from_millis(time_left as u64);
        //println!("Before");
        let res = match time::timeout(timeout_duration, handle).await {
            Ok(result) => result.unwrap(),
            Err(_) => {
                //println!("Timed out");
                return match pos.active_color {
                    cadabra::Color::White => (a, b, GameResult::Black),
                    cadabra::Color::Black => (a, b, GameResult::White),
                }
            }
        };
        //println!("After");

        let time_used = before.elapsed().as_millis() as i128;

        match pos.active_color {
            cadabra::Color::White => {
                a_time -= time_used;
            }
            cadabra::Color::Black => {
                b_time -= time_used;
            }
        }

        //println!("Move made: {}", res.best_move.unwrap());
        stdout().flush().unwrap();

        if res.best_move.is_none() {
            break;
        }

        pos.make_move(res.best_move.unwrap());
    }

    //println!("Game over: {:?}", pos.get_game_result());

    return (a, b, pos.get_game_result().unwrap_or(GameResult::Draw));
}

async fn eval_against_default(weights: WeightArray) {
    let def = TunerEvaluator::default().get_weights();

    let mut tasks = Vec::new();
    for _ in 0..GAMES {
        tasks.push(task::spawn(duel(0, 1, weights, def)));
        tasks.push(task::spawn(duel(1, 0, def, weights)));
    }

    let results = join_all(tasks).await.into_iter().map(|r| r.unwrap()).collect::<Vec<_>>();

    let mut scores = vec![0f64; 2];
    for (a, b, res) in results {
        scores[a] += res.to_f64() / GAMES as f64;
        scores[b] -= res.to_f64() / GAMES as f64;
    }
    println!("{:?}", scores);
}

#[test]
fn test_duel() {
    let a = TunerEvaluator::default().get_weights();
    let b = TunerEvaluator::default().get_weights();
    let result = tokio::runtime::Runtime::new().unwrap().block_on(duel(0, 1, a, b));
    println!("{:?}", result);
}