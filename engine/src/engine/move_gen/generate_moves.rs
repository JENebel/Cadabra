use super::*;

use PieceType::*;
use MoveType::*;
use Color::*;
use CastlingSide::*;
use Square::*;
use bitintr::{Pext, Pdep};

macro_rules! generate_pawn_captures {
    ($pos: expr, $move_list: expr, $has_enpassant_sq: expr, $src: expr, $check_mask: expr, $pin_mask: expr) => {
        match $has_enpassant_sq {
            true =>  $pos.generate_pawn_captures::<true>($move_list, $src, $check_mask, $pin_mask),
            false => $pos.generate_pawn_captures::<false>($move_list, $src, $check_mask, $pin_mask)
        }
    };
}

impl Position {
    /// Generate all legal moves for the position
    #[inline(always)]
    pub fn generate_moves(&self) -> MoveList {
        match self.active_color {
            White => self.generate_moves_internal::<{ White }, false>(),
            Black => self.generate_moves_internal::<{ Black }, false>(),
        }
    }

    /// Generate legal captures only (incl. en passant and capture-promotions), as
    /// `generate_moves().retain_captures()` but without generating the quiet moves
    #[inline(always)]
    pub fn generate_captures(&self) -> MoveList {
        match self.active_color {
            White => self.generate_moves_internal::<{ White }, true>(),
            Black => self.generate_moves_internal::<{ Black }, true>(),
        }
    }

    /// `generate_moves` into a new list that the caller made (`MoveList::new()`): the search keeps
    /// the list where it is instead of copying 1 KB per node
    #[inline(always)]
    pub fn generate_moves_into(&self, move_list: &mut MoveList) {
        match self.active_color {
            White => self.fill_moves::<{ White }, false>(move_list),
            Black => self.fill_moves::<{ Black }, false>(move_list),
        }
    }

    /// `generate_captures` into a new list that the caller made
    #[inline(always)]
    pub fn generate_captures_into(&self, move_list: &mut MoveList) {
        match self.active_color {
            White => self.fill_moves::<{ White }, true>(move_list),
            Black => self.fill_moves::<{ Black }, true>(move_list),
        }
    }

    #[inline(always)]
    fn generate_moves_internal<const COLOR: Color, const CAPTURES: bool>(&self) -> MoveList {
        let mut move_list = MoveList::new();
        self.fill_moves::<COLOR, CAPTURES>(&mut move_list);
        move_list
    }

    #[inline(always)]
    fn fill_moves<const COLOR: Color, const CAPTURES: bool>(&self, move_list: &mut MoveList) {

        let check_mask = self.generate_check_mask(COLOR);

        // If in double check, only king can move
        let in_check = !(!check_mask).is_empty();
        let checkers = (check_mask & self.color_bb(COLOR.opposite())).pop_count();
        if in_check && checkers > 1 {
            self.generate_king_moves::<false, CAPTURES>(move_list);
            return
        }

        // Generate the pin masks
        let hv_pin = self.generate_hv_pin_mask(COLOR);
        let d12_pin = self.generate_d12_pin_mask(COLOR);
        let opp_or_empty = if CAPTURES { self.color_bb(COLOR.opposite()) } else { !self.color_bb(COLOR) };

        // Pawn moves
        self.generate_pawn_moves::<CAPTURES>(move_list, check_mask, hv_pin, d12_pin);

        // Knight moves. Only unpinned can move
        let unpinned_knights = self.bb(COLOR, Knight) & !(hv_pin | d12_pin);
        for src in unpinned_knights {
            let seen = knight_attacks(src);
            let legal = seen & opp_or_empty & check_mask;
            self.add_normal_moves(move_list, src, legal)
        }

        // Rook moves
        let rooks = self.bb(COLOR, Rook);
        let pinned_rooks = rooks & hv_pin;
        for src in pinned_rooks {
            let seen = hv_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask & hv_pin;
            self.add_normal_moves(move_list, src, legal)
        }

        let unpinned_rooks = rooks & !(hv_pin | d12_pin);
        for src in unpinned_rooks {
            let seen = hv_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask;
            self.add_normal_moves(move_list, src, legal)
        }

        // Bishop moves
        let bishops = self.bb(COLOR, Bishop);
        let pinned_bishops = bishops & d12_pin;
        for src in pinned_bishops {
            let seen = d12_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask & d12_pin;
            self.add_normal_moves(move_list, src, legal)
        }

        let unpinned_bishops = bishops & !(hv_pin | d12_pin);
        for src in unpinned_bishops {
            let seen = d12_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask;
            self.add_normal_moves(move_list, src, legal)
        }

        // Queen moves
        let queens = self.bb(COLOR, Queen);
        let hv_pinned_queens = queens & hv_pin;
        for src in hv_pinned_queens {
            let seen = hv_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask & hv_pin;
            self.add_normal_moves(move_list, src, legal)
        }

        let d12_pinned_queens = queens & d12_pin;
        for src in d12_pinned_queens {
            let seen = d12_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask & d12_pin;
            self.add_normal_moves(move_list, src, legal)
        }

        let unpinned_queens = queens & !(hv_pin | d12_pin);
        for src in unpinned_queens {
            let seen = d12_attacks(src, self.all_occupancies) | hv_attacks(src, self.all_occupancies);
            let legal = seen & opp_or_empty & check_mask;
            self.add_normal_moves(move_list, src, legal)
        }

        // King moves
        if CAPTURES {
            self.generate_king_moves::<false, true>(move_list);
        } else {
            self.generate_king_moves::<true, false>(move_list);
        }
    }

    #[inline(always)]
    fn add_normal_moves(&self, move_list: &mut MoveList, src: u8, legal_targets: Bitboard) {
        for dst in legal_targets {
            let is_capture = self.color_bb(self.active_color.opposite()).get_bit(dst);
            move_list.push(Move::new_normal(src, dst, is_capture));
        }
    }

    #[inline(always)]
    fn generate_quiet_pawn_moves(&self, move_list: &mut MoveList, src: u8, valid_mask: Bitboard) {
        let dst = if self.active_color.is_white() {
            src - 8
        } else {
            src + 8
        };

        // If square in front free
        if !self.all_occupancies.get_bit(dst) {
            // Determine if promotion
            if END_RANKS.get_bit(dst) {
                if valid_mask.get_bit(dst) {
                    move_list.push(Move::new_promotion(src, dst, Queen,  false));
                    move_list.push(Move::new_promotion(src, dst, Rook,   false));
                    move_list.push(Move::new_promotion(src, dst, Bishop, false));
                    move_list.push(Move::new_promotion(src, dst, Knight, false));
                }
            }
            else {
                // Normal move
                if valid_mask.get_bit(dst) {
                    move_list.push(Move::new_normal(src, dst, false));
                }

                // Check for double push ability
                let (double_push_sq, init_rank) = if self.active_color.is_white() {
                    (src - 16, PAWN_INIT_WHITE_RANK)
                } else {
                    (src + 16, PAWN_INIT_BLACK_RANK)
                };

                if init_rank.get_bit(src) && ((!self.all_occupancies) & valid_mask).get_bit(double_push_sq) {
                    move_list.push(Move::new(src, double_push_sq, DoublePush));
                }
            }
        }
    }

    #[inline(always)]
    fn generate_pawn_captures<const HAS_ENPASSANT: bool>(&self, move_list: &mut MoveList, src: u8, check_mask: Bitboard, pin_mask: Bitboard) {
        let color = self.active_color;

        let valid_mask = check_mask & pin_mask;

        let promotion_rank = if color.is_white() {
            PAWN_INIT_BLACK_RANK
        } else {
            PAWN_INIT_WHITE_RANK
        };

        let promoting = promotion_rank.get_bit(src);

        let attacks = pawn_attacks(src, color);

        let captures = attacks & valid_mask & self.color_bb(color.opposite());
        for dst in captures {
            if !promoting {
                move_list.push(Move::new_normal(src, dst, true));
            } else {
                move_list.push(Move::new_promotion(src, dst, Queen,  true));
                move_list.push(Move::new_promotion(src, dst, Rook,   true));
                move_list.push(Move::new_promotion(src, dst, Bishop, true));
                move_list.push(Move::new_promotion(src, dst, Knight, true));
            }
        }

        // Return if no npassant
        if !HAS_ENPASSANT {
            return
        }

        let captures = attacks & pin_mask & self.enpassant_square_bitboard;

        for enp_sq in captures {
            let captured = match color {
                White => enp_sq + 8,
                Black => enp_sq - 8,
            };

            // Check mask check
            if !check_mask.get_bit(enp_sq) && !check_mask.get_bit(captured) {
                return
            }

            let pin_mask = self.generate_enpassant_pin_mask(color, src);
            if !pin_mask.get_bit(captured) {
                // Not opening up after enpassant capture
                move_list.push(Move::new(src, enp_sq, Enpassant));
            }
        }
    }

    #[inline(always)]
    fn generate_pawn_moves<const CAPTURES: bool>(&self, move_list: &mut MoveList, check_mask: Bitboard, hv_pin: Bitboard, d12_pin: Bitboard) {
        let pawns = self.bb(self.active_color, Pawn);
        let has_enpassant = !self.enpassant_square_bitboard.is_empty();

        let hv_pinned_pawns = pawns & hv_pin;
        if !CAPTURES {
            for src in hv_pinned_pawns {
                self.generate_quiet_pawn_moves(move_list, src, check_mask & hv_pin)
            }
        }

        let d12_pinned_pawns = pawns & d12_pin;
        for src in d12_pinned_pawns {
            generate_pawn_captures!(self, move_list, has_enpassant, src, check_mask, d12_pin);
        }

        let unpinned_pawns = pawns & !(hv_pin | d12_pin);
        for src in unpinned_pawns {
            if !CAPTURES {
                self.generate_quiet_pawn_moves(move_list, src, check_mask);
            }
            generate_pawn_captures!(self, move_list, has_enpassant, src, check_mask, Bitboard::FULL);
        }
    }

    #[inline(always)]
    fn generate_king_moves<const GEN_CASTLING: bool, const CAPTURES: bool>(&self, move_list: &mut MoveList) {
        let color = self.active_color;

        // Enemy pawn attacks for all pawns at once (square 0 = a8, white pawns move to lower squares)
        let opp_pawns = self.bb(color.opposite(), Pawn).as_u64();
        let pawn_attacked = if color.is_white() {
            ((opp_pawns << 7) & !unsafe { *FILE_MASKS.get_unchecked(7) }) | ((opp_pawns << 9) & !unsafe { *FILE_MASKS.get_unchecked(0) })
        } else {
            ((opp_pawns >> 7) & !unsafe { *FILE_MASKS.get_unchecked(0) }) | ((opp_pawns >> 9) & !unsafe { *FILE_MASKS.get_unchecked(7) })
        };

        let attacked = 
            Bitboard(pawn_attacked)                  |
            self.get_attacked_wo_king(color, Knight) |
            self.get_attacked_wo_king(color, Bishop) |
            self.get_attacked_wo_king(color, Rook)   |
            self.get_attacked_wo_king(color, Queen)  |
            self.get_attacked_wo_king(color, King);

        let king_pos = self.king_position(color);
        let opp_or_empty = if CAPTURES { self.color_bb(color.opposite()) } else { !self.color_bb(color) };

        let legal = king_attacks(king_pos) & !attacked & opp_or_empty;

        self.add_normal_moves(move_list, king_pos, legal);

        if !GEN_CASTLING || !(attacked & self.bb(color, King)).is_empty() {
            return
        }

        // Castling
        match color {
            Color::White => {
                if self.castling_ability.is_side_available(WhiteKingSide) {
                    let none_attacked = WhiteKingSide.attacked_mask() & attacked;
                    let between_open = WhiteKingSide.open_mask() & self.all_occupancies;
                    if (none_attacked | between_open).is_empty() {
                        move_list.push(Move::new(e1 as u8, g1 as u8, CastleKingSide));
                    }
                }
                if self.castling_ability.is_side_available(WhiteQueenSide) {
                    let none_attacked = WhiteQueenSide.attacked_mask() & attacked;
                    let between_open = WhiteQueenSide.open_mask() & self.all_occupancies;
                    if (none_attacked | between_open).is_empty() {
                        move_list.push(Move::new(e1 as u8, c1 as u8, CastleQueenSide));
                    }
                }
            },
            Color::Black => {
                if self.castling_ability.is_side_available(BlackKingSide) {
                    let none_attacked = BlackKingSide.attacked_mask() & attacked;
                    let between_open = BlackKingSide.open_mask() & self.all_occupancies;
                    if (none_attacked | between_open).is_empty() {
                        move_list.push(Move::new(e8 as u8, g8 as u8, CastleKingSide));
                    }
                }
                if self.castling_ability.is_side_available(BlackQueenSide) {
                    let none_attacked = BlackQueenSide.attacked_mask() & attacked;
                    let between_open = BlackQueenSide.open_mask() &self.all_occupancies;
                    if (none_attacked | between_open).is_empty() {
                        move_list.push(Move::new(e8 as u8, c8 as u8, CastleQueenSide));
                    }
                }
            }
        }
    }

    #[inline(always)]
    fn get_attacked_wo_king(&self, color: Color, piece_type: PieceType) -> Bitboard {
        let occ_wo_king = self.all_occupancies ^ self.bb(color, King);

        let bb = self.bb(color.opposite(), piece_type);
        let mut mask = Bitboard::EMPTY;
        for piece in bb {
            mask |= get_attacks(piece, color.opposite(), piece_type, occ_wo_king)
        };

        mask
    }

    #[inline(always)]
    fn generate_check_mask(&self, color: Color) -> Bitboard {
        let opp_color = color.opposite();
        let king_pos = self.king_position(color);
        let mut mask = Bitboard::EMPTY;

        let king_rays = hv_attacks(king_pos, self.all_occupancies) | d12_attacks(king_pos, self.all_occupancies);

        // Maybe move to pregenerated to optimize? TODO
        let hv_sliders = self.bb(opp_color, Rook) | self.bb(opp_color, Queen);
        for slider in hv_sliders {
            let slider_check_mask = unsafe { *SLIDER_HV_CHECK_MASK.get_unchecked(king_pos as usize * 64 + slider as usize) };

            if (slider_check_mask & king_rays) == slider_check_mask {
                //In check
                mask |= slider_check_mask;
            }
        }

        // Maybe move to pregenerated to optimize? TODO
        let d12_sliders = self.bb(opp_color, Bishop) | self.bb(opp_color, Queen);
        for slider in d12_sliders {
            let slider_check_mask = unsafe { *SLIDER_D12_CHECK_MASK.get_unchecked(king_pos as usize * 64 + slider as usize) };

            if (slider_check_mask & king_rays) == slider_check_mask {
                //In check
                mask |= slider_check_mask;
            }
        }

        mask |= pawn_attacks(king_pos, color) & self.bb(opp_color, Pawn);
        mask |= knight_attacks(king_pos) & self.bb(opp_color, Knight);

        if !mask.is_empty() {
            mask
        } else {
            Bitboard::FULL
        }
    }

    #[inline(always)]
    fn generate_hv_pin_mask(&self, color: Color) -> Bitboard {
        let opp_color = color.opposite();
        let mut mask = 0;

        let h_sliders = unsafe { *RANK_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Rook) | self.bb(opp_color, Queen));
        for slider in h_sliders {
            mask |= self.pin_mask_h(self.all_occupancies, slider);
        }

        let v_sliders = unsafe { *FILE_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Rook) | self.bb(opp_color, Queen));
        for slider in v_sliders {
            mask |= self.pin_mask_v(self.all_occupancies, slider);
        }

        Bitboard(mask)
    }

    #[inline(always)]
    fn generate_d12_pin_mask(&self, color: Color) -> Bitboard {
        let opp_color = color.opposite();
        let mut mask = 0;

        let d1_sliders = unsafe { *D1_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Bishop) | self.bb(opp_color, Queen));
        for slider in d1_sliders {
            mask |= self.pin_mask_d1(self.all_occupancies, slider)
        }

        let d2_sliders = unsafe { *D2_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Bishop) | self.bb(opp_color, Queen));
        for slider in d2_sliders {
            mask |= self.pin_mask_d2(self.all_occupancies, slider)
        }
        
        Bitboard(mask)
    }

    #[inline(always)]
    fn generate_enpassant_pin_mask(&self, color: Color, src: u8) -> Bitboard {
        let opp_color = color.opposite();

        let occ = self.all_occupancies ^ 1 << src;
        let mut mask = 0;

        let h_sliders = unsafe { *RANK_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Rook) | self.bb(opp_color, Queen));
        for slider in h_sliders {
            mask |= self.pin_mask_h(occ, slider)
        }

        let d1_sliders = unsafe { *D1_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Bishop) | self.bb(opp_color, Queen));
        for slider in d1_sliders {
            mask |= self.pin_mask_d1(occ, slider)
        }

        let d2_sliders = unsafe { *D2_MASKS.get_unchecked(self.king_position(color) as usize) } & (self.bb(opp_color, Bishop) | self.bb(opp_color, Queen));
        for slider in d2_sliders {
            mask |= self.pin_mask_d2(occ, slider)
        }

        mask |= self.generate_d12_pin_mask(color);

        Bitboard(mask)
    }
    
    /// The pin mask without pext and pdep: the squares from the king to the slider, if exactly one
    /// piece stands between them. `lines` has those squares, with the slider's own.
    #[inline(always)]
    fn pin_mask_by_count(&self, lines: &'static [u64; 4096], occ: Bitboard, slider_pos: u8) -> u64 {
        let king_pos = self.king_position(self.active_color) as usize;
        let line = unsafe { *lines.get_unchecked(king_pos * 64 + slider_pos as usize) };
        if (line & occ.as_u64()).count_ones() == 2 { line } else { 0 }
    }

    #[inline(always)]
    fn pin_mask_h(&self, occ: Bitboard, slider_pos: u8) -> u64 {
        if cfg!(target_family = "wasm") {
            return self.pin_mask_by_count(&SLIDER_HV_CHECK_MASK, occ, slider_pos)
        }
        let king_pos = self.king_position(self.active_color) as usize;

        let rank = unsafe { *RANK_MASKS.get_unchecked(king_pos) };

        let pexed = occ.as_u64().pext(rank);

        let kp = unsafe { *LOOKUP_FILE.get_unchecked(king_pos) };
        let sq = unsafe { *LOOKUP_FILE.get_unchecked(slider_pos as usize) };

        let index = 2048*kp + 256*sq + pexed as usize;
        debug_assert!(index < PIN_MASKS.len());
        let mask = unsafe { *PIN_MASKS.get_unchecked(index) };

        mask.pdep(rank)
    }

    #[inline(always)]
    fn pin_mask_v(&self, occ: Bitboard, slider_pos: u8) -> u64 {
        if cfg!(target_family = "wasm") {
            return self.pin_mask_by_count(&SLIDER_HV_CHECK_MASK, occ, slider_pos)
        }
        let king_pos = self.king_position(self.active_color) as usize;

        let file = unsafe { *FILE_MASKS.get_unchecked(king_pos) };

        let pexed = occ.as_u64().pext(file);

        let kp = 7 - unsafe { *LOOKUP_RANK.get_unchecked(king_pos) };
        let sq = 7 - unsafe { *LOOKUP_RANK.get_unchecked(slider_pos as usize) };
        let index = 2048*kp + 256*sq + pexed as usize;

        debug_assert!(index < PIN_MASKS.len());
        let mask = unsafe { *PIN_MASKS.get_unchecked(index) };

        mask.pdep(file)
    }

    #[inline(always)]
    fn pin_mask_d1(&self, occ: Bitboard, slider_pos: u8) -> u64 {
        if cfg!(target_family = "wasm") {
            return self.pin_mask_by_count(&SLIDER_D12_CHECK_MASK, occ, slider_pos)
        }
        let king_pos = self.king_position(self.active_color) as usize;

        let diagonal = unsafe { *D1_MASKS.get_unchecked(king_pos) };

        let pexed = occ.as_u64().pext(diagonal);
        let kp = unsafe { *LOOKUP_D2.get_unchecked(king_pos) };
        let sq = unsafe { *LOOKUP_D2.get_unchecked(slider_pos as usize) };

        let index = 2048*kp + 256*sq + pexed as usize;
        debug_assert!(index < PIN_MASKS.len());
        let mask = unsafe { *PIN_MASKS.get_unchecked(index) };

        mask.pdep(diagonal)
    }

    #[inline(always)]
    fn pin_mask_d2(&self, occ: Bitboard, slider_pos: u8) -> u64 {
        if cfg!(target_family = "wasm") {
            return self.pin_mask_by_count(&SLIDER_D12_CHECK_MASK, occ, slider_pos)
        }
        let king_pos = self.king_position(self.active_color) as usize;

        let diagonal = unsafe { *D2_MASKS.get_unchecked(king_pos) };

        let pexed = occ.as_u64().pext(diagonal);

        // sq and kp are flipped to get correct mask
        let kp = unsafe { *LOOKUP_D1.get_unchecked(king_pos) };
        let sq = unsafe { *LOOKUP_D1.get_unchecked(slider_pos as usize) };

        let index = 2048*kp + 256*sq + pexed as usize;
        debug_assert!(index < PIN_MASKS.len());
        let mask = unsafe { *PIN_MASKS.get_unchecked(index) };

        mask.pdep(diagonal)
    }

    /// Determines whether the current player is in check
    pub fn is_in_check(&self) -> bool {
        let color = self.active_color;
        let opp_color = color.opposite();
        let king_pos = self.king_position(color);
        !(pawn_attacks(king_pos, color) & self.bb(opp_color, Pawn)).is_empty() ||
        !(knight_attacks(king_pos) & self.bb(opp_color, Knight)).is_empty() ||
        !(d12_attacks(king_pos, self.all_occupancies) & (self.bb(opp_color, Bishop) | self.bb(opp_color, Queen))).is_empty() ||
        !(hv_attacks(king_pos, self.all_occupancies) & (self.bb(opp_color, Rook) | self.bb(opp_color, Queen))).is_empty()
    }
}