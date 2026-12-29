use std::fmt::{Display, Write};

use super::*;

use Color::*;
use PieceType::*;

#[derive(Clone, Copy)]
pub struct Position {
    pub bitboards: [Bitboard; 12],

    //3 occupancy bitboards
    pub color_occupancies: [Bitboard; 2],
    pub all_occupancies: Bitboard,

    pub piece_squares: [PieceType; 64],

    pub active_color: Color,
    pub enpassant_square_bitboard: Bitboard,
    pub castling_ability: CastlingAbility,

    pub full_moves: u8,
    pub half_moves: u8,
    pub zobrist_hash: u64,
}

impl Position {
    pub fn start_pos() -> Self {
        Position::from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1").unwrap()
    }

    pub fn from_fen(input: &str) -> Result<Self, String> {
        let mut split = input.trim().split(' ');
        
        // Get and remember board pieces string
        let board_str = match split.next() {
            Some(str) => str,
            None => return Err(format!("Expected board string in fen")),
        };

        // Active color
        let active_color = if let Some(color_str) = split.next() {
            Color::from_str(color_str)?
        } else {
            return Err(format!("Expected a color char"))
        };

        // Castling ability
        let castling_ability = CastlingAbility::from_str(split.next().unwrap_or("-"))?;

        // Enpassant square
        let mut enpassant_square = Bitboard::EMPTY;
        if let Some(enp_str) = split.next() {
            if enp_str != "-" {
                enpassant_square.set_bit(Square::from_str(enp_str)? as u8)
            }
        };

        // 50 move rule count
        let half_moves: u8 = if let Some(hm_str) = split.next() {
            match hm_str.parse() {
                Ok(i) => i,
                Err(_) => return Err(format!("Half moves was not a number")),
            }
        } else { 0 };

        // Full moves
        let full_moves: u8 = if let Some(fm_str) = split.next() {
            match fm_str.parse() {
                Ok(i) => i,
                Err(_) => return Err(format!("Full moves was not a number")),
            }
        } else { 0 };

        // Init position with empty board
        let mut pos = Position { 
            bitboards: [Bitboard::EMPTY; 12],
            color_occupancies: [Bitboard::EMPTY; 2],
            all_occupancies: Bitboard::EMPTY,
            piece_squares: [Empty; 64],
            active_color,
            enpassant_square_bitboard: enpassant_square,
            castling_ability,
            full_moves,
            half_moves,
            zobrist_hash: 0,
        };

        // Place pieces
        let mut square = 0;
        for char in board_str.chars() {
            if square > 63 {
                return Err(format!("Board from fen does not fit on the board"))
            }
            
            if let Some(i) = char.to_digit(10) {
                square += i as u8
            } else if char != '/' {
                let (color, piece_type) = char_to_piece(char)?;
                pos.place_piece(color, piece_type, square);
                square += 1;
            }
        }
        
        // Positions the search can't handle: a missing or extra king, the side not to move in
        // check (its king could be captured), or pawns on the first or last rank
        if pos.bb(White, King).pop_count() != 1 || pos.bb(Black, King).pop_count() != 1 {
            return Err(format!("Each side must have exactly one king"))
        }
        if (pos.bb(White, Pawn).0 | pos.bb(Black, Pawn).0) & 0xFF000000000000FF != 0 {
            return Err(format!("Pawns can't stand on the first or last rank"))
        }
        let mut other = pos;
        other.active_color = pos.active_color.opposite();
        if other.is_in_check() {
            return Err(format!("The side not to move is in check"))
        }

        // Drop an en passant square that no pawn can capture on, as make_move does
        if let Some(sq) = pos.enpassant_sq() {
            let capturer = pos.active_color;
            if pawn_attacks(sq, capturer.opposite()) & pos.bb(capturer, Pawn).0 == 0 {
                pos.enpassant_square_bitboard = Bitboard::EMPTY;
            }
        }

        // Initialize zobrist
        pos.generate_zobrist_hash();

        Ok(pos)
    }

    pub fn enpassant_sq(&self) -> Option<u8> {
        if self.enpassant_square_bitboard.is_empty() {
            None
        } else {
            Some(self.enpassant_square_bitboard.least_significant())
        }
    }

    #[inline(always)]
    pub fn piece_type_at(&self, square: u8) -> PieceType {
        debug_assert!(square < 64);
        unsafe { *self.piece_squares.get_unchecked(square as usize) }
    }

    pub fn piece_at(&self, square: u8) -> (Color, PieceType) {
        let cl = Color::from(self.color_bb(Black).get_bit(square));
        let pt = self.piece_type_at(square);
        (cl, pt)
    }

    pub fn fen_string(&self) -> String {
        let mut result = String::new();
        for r in 0..8 {
            let mut since = 0;

            for f in 0..8 {
                let p = self.piece_at(r * 8 + f);
                if p.1 != Empty { 
                    if since > 0 {
                        write!(result, "{since}").unwrap();
                        since = 0;
                    }
                    write!(result, "{}", piece_char(p.0, p.1)).unwrap();
                } else {
                    since += 1
                }
            }
            if since > 0 { write!(result, "{since}").unwrap() }
            if r < 7 { write!(result, "/").unwrap() }
        }

        write!(result, " {}", 
            match self.active_color {
                White => 'w',
                Black => 'b',
            }
        ).unwrap();

        write!(result, " {}", self.castling_ability).unwrap();

        if !self.enpassant_square_bitboard.is_empty() {
            write!(result, " {}", Square::from(self.enpassant_square_bitboard.least_significant())).unwrap()
        } else {
            write!(result, " -").unwrap()
        }

        write!(result, " {}", self.half_moves).unwrap();
        write!(result, " {}", self.full_moves).unwrap();

        result
    }

    // Unchecked indexing below: piece_type is never Empty here (debug-asserted) and squares
    // are always 0..64.

    #[inline(always)]
    pub fn bb(&self, color: Color, piece_type: PieceType) -> Bitboard {
        debug_assert!(piece_type != Empty);
        unsafe { *self.bitboards.get_unchecked(piece_type.index(color)) }
    }

    #[inline(always)]
    pub fn color_bb(&self, color: Color) -> Bitboard {
        unsafe { *self.color_occupancies.get_unchecked(color as usize) }
    }

    #[inline(always)]
    pub fn place_piece(&mut self, color: Color, piece_type: PieceType, square: u8) {
        debug_assert!(piece_type != Empty && square < 64);
        unsafe {
            self.bitboards.get_unchecked_mut(piece_type.index(color)).set_bit(square);
            self.color_occupancies.get_unchecked_mut(color as usize).set_bit(square);
            self.all_occupancies.set_bit(square);
            *self.piece_squares.get_unchecked_mut(square as usize) = piece_type;
        }
    }

    #[inline(always)]
    pub fn remove_piece(&mut self, color: Color, piece_type: PieceType, square: u8) {
        debug_assert!(piece_type != Empty && square < 64);
        unsafe {
            self.bitboards.get_unchecked_mut(piece_type.index(color)).unset_bit(square);
            self.color_occupancies.get_unchecked_mut(color as usize).unset_bit(square);
            self.all_occupancies.unset_bit(square);
            *self.piece_squares.get_unchecked_mut(square as usize) = Empty;
        }
    }

    /// Gets the position of the king of the given color
    #[inline(always)]
    pub fn king_position(&self, color: Color) -> u8 {
        self.bb(color, King).least_significant()
    }

    pub fn is_insufficient_material(&self) -> bool {
        let white_insufficient = self.color_bb(White).pop_count() == 1 || (self.color_bb(White).pop_count() == 2 && (!self.bb(White, Knight).is_empty() || !self.bb(White, Bishop).is_empty()));
        let black_insufficient = self.color_bb(Black).pop_count() == 1 || (self.color_bb(Black).pop_count() == 2 && (!self.bb(Black, Knight).is_empty() || !self.bb(Black, Bishop).is_empty()));

        white_insufficient && black_insufficient
    }

    pub fn get_game_result(&self) -> Option<GameResult> {
        if self.is_insufficient_material() {
            return Some(GameResult::Draw)
        }

        if self.generate_moves().len() == 0 {
            if self.is_in_check() {
                Some(self.active_color.opposite().into())
            } else {
                Some(GameResult::Draw)
            }
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum GameResult {
    White = 1,
    Black = -1,
    Draw = 0,
}

impl GameResult {
    pub fn to_f64(self) -> f64 {
        match self {
            GameResult::White => 1.0,
            GameResult::Black => -1.0,
            GameResult::Draw => 0.0,
        }
    }
}

impl From<Color> for GameResult {
    fn from(color: Color) -> Self {
        match color {
            White => GameResult::White,
            Black => GameResult::Black,
        }
    }
}

impl Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "\n  ┌────┬────┬────┬────┬────┬────┬────┬────┐")?;
        for y in 0..8 {
            write!(f, "{} │", 8 - y)?;
            for x in 0..8 {
                if let Some(piece_index) = (0..=11).find(|i| self.bitboards[*i].get_bit(8*y+x)) {
                    write!(f, " {}{} ", PIECE_STRINGS[piece_index], if piece_index < 6 {"."} else {" "})?;
                } else {
                    write!(f, "    ")?;
                }
                
                if x < 7 { write!(f, "│")? };
            }
            writeln!(f, "│")?;
            if y < 7 { writeln!(f, "  ├────┼────┼────┼────┼────┼────┼────┼────┤")? };
        }
        writeln!(f, "  └────┴────┴────┴────┴────┴────┴────┴────┘")?;
        writeln!(f, "    a    b    c    d    e    f    g    h\n")?;

        writeln!(f, "{}", self.fen_string())
    }
}