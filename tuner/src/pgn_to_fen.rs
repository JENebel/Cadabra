use std::{path::PathBuf, io::{BufReader, LineWriter, Write}, fs::File, ops::ControlFlow, time::Instant};
use cadabra::*;
use pgn_reader::{Visitor, Skip, Reader, SanPlus, RawTag, RawComment};
use shakmaty::{*, fen::Epd, Position};

struct GameParser {
    games: usize,
    pos: Chess,
    lines: Vec<String>,
    valid_lines: Vec<String>,
    fens: u64,
    outcome: String,
    prev_fen: String,
    context: SearchContext,
    equal_score: usize,
    different_score: usize,
    /// Set when the game can't be used (unfinished, or a move failed to parse)
    broken: bool,
}

impl GameParser {
    fn new() -> GameParser {
        GameParser { 
            games: 0,
            pos: Chess::default(),
            lines: Vec::new(),
            valid_lines: Vec::new(),
            outcome: String::new(),
            fens: 0,
            prev_fen: String::new(),
            context: SearchContext::new(Search::new(Settings::default()), SearchArgs::new_simple_depth(0), cadabra::Position::start_pos(), Instant::now(), false),
            equal_score: 0,
            different_score: 0,
            broken: false,
        }
    }
}

impl Visitor for GameParser {
    type Tags = ();
    type Movetext = ();
    type Output = ();

    fn begin_tags(&mut self) -> ControlFlow<Self::Output, Self::Tags> {
        self.pos = Chess::default();
        self.broken = false;
        self.outcome.clear();
        self.games += 1;
        if self.games % 1000 == 0 {
            println!("Games: {}. Equal score: {}%", self.games, self.equal_score as f64 / (self.equal_score + self.different_score) as f64 * 100.);
        }
        ControlFlow::Continue(())
    }

    fn tag(&mut self, _tags: &mut (), key: &[u8], value: RawTag<'_>) -> ControlFlow<Self::Output> {
        if key == b"Result" {
            self.outcome = String::from_utf8(value.0.to_vec()).unwrap();
            if !matches!(self.outcome.as_str(), "1-0" | "0-1" | "1/2-1/2") {
                self.broken = true;
            }
        }
        if key == b"FEN" {
            // Games from a custom start position
            if let Ok(fen) = String::from_utf8(value.0.to_vec()).unwrap().parse::<fen::Fen>() {
                if let Ok(p) = fen.into_position(CastlingMode::Standard) {
                    self.pos = p;
                    return ControlFlow::Continue(());
                }
            }
            self.broken = true;
        }
        ControlFlow::Continue(())
    }

    fn begin_movetext(&mut self, _tags: ()) -> ControlFlow<Self::Output, Self::Movetext> {
        ControlFlow::Continue(())
    }

    fn san(&mut self, _movetext: &mut (), san_plus: SanPlus) -> ControlFlow<Self::Output> {
        if self.broken {
            return ControlFlow::Continue(());
        }
        if let Ok(m) = san_plus.san.to_move(&self.pos) {
            self.pos.play_unchecked(m);
            self.prev_fen = Epd::from_position(&self.pos, EnPassantMode::Legal).to_string();
            self.fens += 1;
        } else {
            // Desynced from the game: don't label later positions with stale FENs
            self.broken = true;
        }
        ControlFlow::Continue(())
    }

    fn comment(&mut self, _movetext: &mut (), comment: RawComment<'_>) -> ControlFlow<Self::Output> {
        let comment = String::from_utf8(comment.0.to_vec()).unwrap();
        if self.broken || comment.contains("book") || comment.contains("M") {
            return ControlFlow::Continue(());
        }

        let pos = cadabra::Position::from_fen(&self.prev_fen).unwrap();

        // Only quiet positions: not in check, and quiescence agrees with the static eval
        if pos.is_in_check() {
            return ControlFlow::Continue(());
        }
        let eval = pos.evaluate(CONST_EVALUATOR);
        let q_sqore = quiescence(&pos, -INFINITY, INFINITY, 0, pos.is_in_check(), &mut self.context, CONST_EVALUATOR);

        if eval != q_sqore {
            self.different_score += 1;
            return ControlFlow::Continue(());
        } else {
            self.equal_score += 1;
        }

        let result = match self.outcome.as_str() {
            "1-0" => "1",
            "0-1" => "0",
            "1/2-1/2" => "½",
            r => panic!("Invalid result: {r}"),
        };

        let line = format!("[{}]{}", result, self.prev_fen);
        // Every 20th game is held out whole, so validation measures generalisation to unseen games
        if self.games % 20 == 0 {
            self.valid_lines.push(line);
        } else {
            self.lines.push(line);
        }
        ControlFlow::Continue(())
    }

    fn begin_variation(&mut self, _movetext: &mut ()) -> ControlFlow<Self::Output, Skip> {
        ControlFlow::Continue(Skip(true)) // stay in the mainline
    }

    fn end_game(&mut self, _movetext: ()) -> Self::Output {}
}

/// Generates a fen file from a pgn file.
/// 
/// Excludes book moves and moves where mate is found.
pub fn generate_fen_from_pgn(pgn_path: PathBuf) -> PathBuf {
    let fen_path = pgn_path.with_extension("fen");
    generate_fen_from_pgns(&[pgn_path], fen_path)
}

/// Extracts quiet, labelled positions from several pgn files into one shuffled fen file.
pub fn generate_fen_from_pgns(pgn_paths: &[PathBuf], fen_path: PathBuf) -> PathBuf {
    let mut writer = LineWriter::new(File::create(fen_path.clone()).expect("Unable to create file"));
    let mut parser = GameParser::new();

    let before = Instant::now();
    for pgn_path in pgn_paths {
        let f = File::open(pgn_path).expect("Unable to open file");
        let mut reader = Reader::new(BufReader::new(f));
        while reader.read_game(&mut parser).unwrap().is_some() {}
    }
    println!("Parsed {} games in {}", parser.games, pretty_duration::pretty_duration(&before.elapsed(), None));
    let before = Instant::now();
    fastrand::shuffle(&mut parser.lines);
    writer.write_all(parser.lines.join("\n").as_bytes()).unwrap();
    println!("Wrote {} fens in {}", parser.lines.len(), pretty_duration::pretty_duration(&before.elapsed(), None));

    let valid_path = valid_path(&fen_path);
    let mut writer = LineWriter::new(File::create(&valid_path).expect("Unable to create file"));
    writer.write_all(parser.valid_lines.join("\n").as_bytes()).unwrap();
    println!("Wrote {} held-out validation fens to {}", parser.valid_lines.len(), valid_path.display());

    fen_path
}
/// Validation positions (from held-out games) are stored next to the data file
pub fn valid_path(fen_path: &std::path::Path) -> PathBuf {
    let mut p = fen_path.as_os_str().to_owned();
    p.push(".valid");
    PathBuf::from(p)
}
