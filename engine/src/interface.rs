use std::{io::stdin, process, thread, sync::mpsc::{channel, Receiver}, time::Instant, str::FromStr};

use super::*;

pub fn interface_loop() {
    let mut game = Game::start_pos();
    
    // Spawn listening thread that reads input without blocking main thread
    let ui_receiver = spawn_ui_listener_thread();

    let mut settings = Settings::default();

    let mut current_search: Search = Search::new(settings);
    let mut search_thread: Option<thread::JoinHandle<()>> = None;
    let mut search_started = Instant::now();

    loop {
        let line = wait_for_input(&ui_receiver);
        let mut command = line.as_str().trim();

        let cmd_name = match take_next(&mut command) {
            Some(name) => name,
            None => continue, // Empty command
        };

        match cmd_name {
            // UCI commands
            "uci" => {
                println!("id name {PKG_NAME} {PKG_VERSION}");
                println!("id author {PKG_AUTHORS}");
                println!();

                // Advertise options
                println!("option name Hash type spin default 256 min 1 max 1048576");
                println!("option name Threads type spin default 1 min 1 max 255");
                println!("option name Ponder type check default false");
                println!("option name Clear Hash type button");
                println!("option name EvalFile type string default {DEFAULT_NETWORK}");
                println!("option name SyzygyPath type string default <empty>");
                println!("option name QuickWin type spin default 0 min 0 max 20000");
                println!("option name UCI_ShowWDL type check default false");
                for p in ALL_PARAMS.iter() {
                    println!("option name {} type spin default {} min {} max {}", p.name, p.default, p.min, p.max);
                }

                // Apply modified settings
                current_search = Search::new(settings);

                println!("uciok")
            },
            "setoption" => {
                if current_search.is_running() {
                    println!("info string cannot change options while a search is running");
                    continue;
                }

                if command == "name Clear Hash" {
                    current_search.tt.clear();
                    continue;
                }

                // A new network makes the cached evaluations stale
                let new_eval = command.starts_with("name EvalFile");
                match parse_set_option(&mut command, settings) {
                    Ok(n_settings) => {
                        settings = n_settings;
                        current_search.update_settings(settings);
                        if new_eval {
                            current_search.clear_tables();
                        }
                    },
                    Err(err) => println!("info string {err}"),
                }
            },
            "isready" => {
                println!("readyok")
            },
            "ucinewgame" => {
                if current_search.is_running() {
                    println!("info string cannot start a new game while a search is running");
                }
                current_search.tt.clear();
                current_search.clear_tables();
            },
            "position" => {
                match parse_position(&mut command) {
                    Ok(n_game) => game = n_game,
                    Err(err) => println!("info string {err}"),
                }
            },
            "go" => {
                if current_search.is_running() {
                    println!("info string a search is already running");
                    continue
                }

                // A go must always be answered with a bestmove: on a bad argument, a short search
                let meta = match parse_go(&mut command, game.pos) {
                    Ok(c) => c,
                    Err(err) => {
                        println!("info string {err}, searching 100 ms");
                        SearchArgs::new_simple_move_time(100)
                    },
                };

                let search = current_search.clone();
                let game = game.clone();
                search_started = Instant::now();
                // Running from here on, so a stop or ponderhit right after the go is never lost
                search.begin(&meta, true);
                search_thread = Some(thread::spawn(move || {
                    search.run(game, meta, true, CONST_EVALUATOR);
                }));
            },
            "stop" => {
                current_search.stop()
            },
            "ponderhit" => {
                current_search.ponderhit(search_started.elapsed().as_millis() as u64)
            },
            "quit" => {
                quit()
            },
            "<eof>" => {
                // Input closed: let a running search report its move, then exit
                if let Some(handle) = search_thread.take() {
                    let _ = handle.join();
                }
                quit()
            },
            "debug" => {
                // Accepted and ignored: there is no debug output
                match take_next(&mut command) {
                    Some("on") | Some("off") => (),
                    _ => println!("info string debug can be 'on' or 'off'"),
                }
            }

            

            // Cadabra specific commands
            "help" => {
                todo!()
            },
            "d" => {
                println!("{}", game.pos);
            },
            "fen" => {
                println!("{}", game.pos.fen_string());
            },
            "x" => { // "x" added for conveniece. Does the same as UCI's 'quit'
                quit()
            },
            "move" => {
                let moov = match take_next(&mut command) {
                    Some(m) => m,
                    None => {
                        println!("Provide a move to make");
                        continue
                    }
                };

                if let Err(err) = game.make_uci_move(moov) {
                    println!("{err}")
                }
            },
            "eval" => {
                println!("Heuristic value: {}", game.pos.evaluate(CONST_EVALUATOR));
                if let Some(net) = current_network() {
                    let mut state = NnueState::new(net);
                    state.refresh(0, &game.pos);
                    println!("Network value: {}", state.evaluate(0, &game.pos));
                }
            },
            "threefold" => {
                println!("{}", game.is_in_3_fold_rep())
            },
            "tb" => {
                // Tablebase probes of the current position (WDL as in the search, and the root move)
                println!("wdl {:?}, root {:?}", syzygy::probe_wdl(&game.pos), syzygy::probe_root(&game.pos).map(|(m, w)| (m.to_string(), w)))
            },
            "insufficient" => {
                println!("{}", game.pos.is_insufficient_material())
            },
            "zobrist" => {
                println!("Zobrist hash:: {:x}", game.pos.zobrist_hash)
            }
            "perft" => {
                parse_perft(&mut command, &game.pos);
            },
            "bench" => {
                match take_next(&mut command) {
                    Some("save") => run_bench(true),
                    None => run_bench(false),
                    Some(arg) => println!("Illegal parameter for bench '{arg}'. Only 'save' is supported"),
                }
            },
            "legal" => {
                for m in game.pos.generate_moves() {
                    println!(" {m}")
                }
            },
            "cleartt" => {
                current_search.tt.clear();
            },
            "fillrate" => {
                println!("Fill rate: {:.2}%", current_search.tt.fill_rate() * 100.0)
            },
            
            _ => println!("info string unknown command '{cmd_name}', use 'help' command for all commands")
        }
    }
}

fn parse_set_option(mut command: &str, mut settings: Settings) -> Result<Settings, String> {
    match take_next(&mut command) {
        Some("name") => (),
        _ => return Err("Expected 'name' in command after 'setoption'".to_string()),
    }
    match take_next(&mut command) {
        Some("Hash") => match take_next(&mut command) {
            Some("value") => match take_next_num(&mut command) {
                Some(megabytes) => {
                    if megabytes < 1 {
                        return Err("Hash must be at least 1 MB".to_string());
                    }
                    settings.transposition_table_mb = megabytes;
                },
                _ => return Err("No value provided for Hash option".to_string())
            },
            _ => return Err("Expected 'value' after 'Hash'".to_string())
        },
        // The GUI decides when to ponder; nothing to configure
        Some("Ponder") => (),
        // Win/draw/loss chances after the score in info lines (from the network's model)
        Some("UCI_ShowWDL") => match take_next(&mut command) {
            Some("value") => match take_next(&mut command) {
                Some(v) if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false") =>
                    set_show_wdl(v.eq_ignore_ascii_case("true")),
                _ => return Err("UCI_ShowWDL must be true or false".to_string())
            },
            _ => return Err("Expected 'value' after 'UCI_ShowWDL'".to_string())
        },
        // Neural network file; the default (or empty): the embedded network, "hce": the handcrafted evaluation
        Some("EvalFile") => match take_next(&mut command) {
            Some("value") => {
                let path = command.trim();
                if path.is_empty() || path == "<empty>" || path == DEFAULT_NETWORK {
                    set_network(Some(default_network()));
                } else if path.eq_ignore_ascii_case("hce") {
                    set_network(None);
                } else {
                    set_network(Some(Network::load(std::path::Path::new(path))?));
                }
            },
            _ => return Err("Expected 'value' after 'EvalFile'".to_string())
        },
        // Syzygy tablebases: folders separated by ':', empty to turn them off
        Some("SyzygyPath") => match take_next(&mut command) {
            Some("value") => match syzygy::init(command) {
                Ok(0) => println!("info string no Syzygy tables in use"),
                Ok(n) => println!("info string Syzygy tables up to {n} pieces loaded"),
                Err(err) => return Err(err),
            },
            None => { let _ = syzygy::init(""); },
            _ => return Err("Expected 'value' after 'SyzygyPath'".to_string()),
        },
        // Less time per move once the game is clearly won: the score in cp from which this applies; 0 = off
        Some("QuickWin") => match take_next(&mut command) {
            Some("value") => match take_next_num::<i16>(&mut command) {
                Some(cp) if cp >= 0 => settings.quick_win = cp,
                _ => return Err("QuickWin must be a score in cp from 0 (off) to 20000".to_string())
            },
            _ => return Err("Expected 'value' after 'QuickWin'".to_string())
        },
        Some("Threads") => match take_next(&mut command) {
            Some("value") => match take_next_num(&mut command) {
                Some(threads) => {
                    if threads < 1 {
                        return Err("Threads must be at least 1".to_string());
                    }
                    settings.threads = threads;
                },
                _ => return Err("No value provided for Threads option".to_string())
            },
            _ => return Err("Expected 'value' after 'Threads'".to_string())
        },
        Some(name) => {
            let param = match find_param(name) {
                Some(p) => p,
                None => return Err(format!("Unknown option name '{name}'")),
            };
            match take_next(&mut command) {
                Some("value") => match take_next_num::<i32>(&mut command) {
                    Some(v) => param.set(v),
                    _ => return Err(format!("No valid value provided for {}", param.name)),
                },
                _ => return Err(format!("Expected 'value' after '{}'", param.name)),
            }
        },
        None => return Err("No option name provided".to_string()),
    }

    Ok(settings)
}

pub fn spawn_ui_listener_thread() -> Receiver<String> {
    let (sender, ui_receiver) = channel::<String>();

    // Spawn listening thread that reads input without blocking main thread
    thread::spawn(move || {
        loop {
            let mut buf = String::new();
            // End of input (GUI closed the pipe) or a read error: quit instead of spinning
            match stdin().read_line(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = sender.send("<eof>".to_string());
                    return;
                }
                Ok(_) => {}
            }
            if sender.send(buf.trim().to_string()).is_err() {
                return;
            }
        }
    });

    ui_receiver
}

pub fn take_next<'a>(command: &'a mut &str) -> Option<&'a str> {
    if command.is_empty() {
        return None
    }

    let (next, rest) = command.split_once(' ').unwrap_or((command, ""));

    let rest = rest.trim();

    *command = rest;

    Some(next)
}

pub fn take_next_num<T: FromStr>(command: &mut &str) -> Option<T> {
    let depth_str = match take_next(command) {
        None => {
            return None
        },
        Some(depth) => {
            depth
        },
    };

    match depth_str.parse::<T>() {
        Ok(depth) => Some(depth),
        Err(_) => {
            None
        },
    }
}

/// A time in milliseconds; negative values (a GUI may send them after an overrun) count as 0
fn take_time(command: &mut &str) -> Option<u128> {
    take_next_num::<i64>(command).map(|t| t.max(0) as u128)
}

fn quit() {
    process::exit(0)
}

fn wait_for_input(ui_receiver: &Receiver<String>) -> String {
    ui_receiver.recv().expect("Error receiving ui command!")
}

fn parse_position(command: &mut &str) -> Result<Game, String> {
    let mut split = command.split("moves");
    let mut pos_str = match split.next() {
        Some(pos_str) => pos_str.trim(),
        None => return Err(format!("No argument provided for position command")),
    };

    let mut game = match take_next(&mut pos_str) {
        Some("startpos") => Game::start_pos(),
        Some("fen") => Game::from_fen(pos_str)?,
        _ => return Err(format!("Illegal position argument"))
    };

    if let Some(mut move_args) = split.next() {
        move_args = move_args.trim();
        while let Some(moov) = take_next(&mut move_args) {
            if let Err(err) = game.make_uci_move(moov) {
                println!("info string {err}, ignoring it and the moves after it");
                break;
            }
        }
    }

    Ok(game)
}

fn parse_go(command: &mut &str, pos: Position) -> Result<SearchArgs, String> {
    let mut max_depth: Option<u8> = None;
    let mut ponder = false;
    let mut infinite = false;
    let mut time: Option<u128> = None;
    let mut inc: Option<u128> = None;
    let mut opp_time: Option<u128> = None;
    let mut movestogo: Option<u8> = None;
    let mut nodes: Option<u128> = None;
    let mut movetime: Option<u128> = None;

    while let Some(arg) = take_next(command) {
        match arg {
            "depth" => {
                max_depth = match take_next_num(command) {
                    Some(d) => Some(d),
                    None => {
                        return Err(format!("Illegal go depth"));
                    },
                };
            },

            "ponder" => ponder = true,
            "infinite" => infinite = true,

            "wtime" => match take_time(command) {
                Some(t) => if pos.active_color.is_white() {
                    time = Some(t);
                } else {
                    opp_time = Some(t);
                },
                None => {
                    return Err(format!("Illegal go wtime"));
                }
            },
            "btime" => match take_time(command) {
                Some(t) => if pos.active_color.is_black() {
                    time = Some(t);
                } else {
                    opp_time = Some(t);
                },
                None => {
                    return Err(format!("Illegal go btime"));
                }
            },
            "winc" => match take_time(command) {
                Some(i) => if pos.active_color.is_white() {
                    inc = Some(i);
                },
                None => {
                    return Err(format!("Illegal go winc"));
                }
            },
            "binc" => match take_time(command) {
                Some(i) => if pos.active_color.is_black() {
                    inc = Some(i);
                },
                None => {
                    return Err(format!("Illegal go binc"));
                }
            },

            "movestogo" => movestogo = match take_next_num(command) {
                Some(m) => Some(m),
                None => {
                    return Err(format!("Illegal go movestogo"));
                },
            },
            // Search for a mate in N moves: 2N-1 plies are enough to find it
            "mate" => match take_next_num::<u8>(command) {
                Some(n) => max_depth = Some(n.saturating_mul(2).saturating_sub(1).max(1)),
                None => return Err(format!("Illegal go mate")),
            },
            // Not supported: the moves are skipped and all moves are searched
            "searchmoves" => {
                println!("info string searchmoves is not supported, searching all moves");
                while command.split(' ').next().is_some_and(|m| m.len() >= 4 && m.as_bytes()[1].is_ascii_digit()) {
                    take_next(command);
                }
            },
            "movetime" => movetime = match take_time(command) {
                Some(m) => Some(m),
                None => {
                    return Err(format!("Illegal go movetime"));
                },
            },
            "nodes" => nodes = match take_next_num(command) {
                Some(n) => Some(n),
                None => {
                    return Err(format!("Illegal go nodes"));
                },
            },
            
            _ => println!("info string ignoring unknown go argument '{arg}'"),
        }
    }

    SearchArgs::new(max_depth, ponder, infinite, time, inc, movestogo, nodes, movetime, opp_time)
}

fn parse_perft(command: &mut &str, pos: &Position) {
    let depth = match take_next_num(command) {
        Some(d) => d,
        None => {
            println!("Illegal perft command");
            return
        },
    };

    let before = Instant::now();
    println!("\n Found: {} moves at depth {depth} in {}ms\n", pos.perft::<true>(depth), before.elapsed().as_millis())
}