include!(concat!(env!("OUT_DIR"), "/sliding_attacks.rs"));
use super::*;
use const_for::*;
use PieceType::*;

pub const WHITE_PAWN_ATTACKS: [u64; 64] = generate_pawn_attacks(true);
pub const BLACK_PAWN_ATTACKS: [u64; 64] = generate_pawn_attacks(false);
pub const KNIGHT_ATTACKS: [u64; 64] = generate_knight_attacks();
pub const KING_ATTACKS: [u64; 64] = generate_king_attacks();

#[inline(always)]
pub fn get_attacks(square: u8, color: Color, piece_type: PieceType, occupancies: Bitboard) -> u64 {
    match piece_type {
        Pawn =>   pawn_attacks(square, color),
        Knight => knight_attacks(square),
        Bishop => d12_attacks(square, occupancies),
        Rook =>   hv_attacks(square, occupancies),
        Queen =>  d12_attacks(square, occupancies) | hv_attacks(square, occupancies),
        King =>   king_attacks(square),
        Empty =>  unsafe { std::hint::unreachable_unchecked() }
    }
}

// The lookups below skip bounds checks: squares are always 0..64, and a pext index is always
// below 2^popcount(mask), which is exactly the size of that square's slice of the attack table.

#[cfg(not(target_family = "wasm"))]
#[inline(always)]
fn hv_index(occ: u64, mask: u64, _: usize) -> usize {
    bitintr::Pext::pext(occ, mask) as usize
}

#[cfg(not(target_family = "wasm"))]
#[inline(always)]
fn d12_index(occ: u64, mask: u64, _: usize) -> usize {
    bitintr::Pext::pext(occ, mask) as usize
}

/// Safety: `square` must be below 64
#[cfg(target_family = "wasm")]
#[inline(always)]
unsafe fn hv_index(occ: u64, mask: u64, square: usize) -> usize {
    magic_index(occ, mask, *HV_MAGICS.get_unchecked(square))
}

/// Safety: `square` must be below 64
#[cfg(target_family = "wasm")]
#[inline(always)]
unsafe fn d12_index(occ: u64, mask: u64, square: usize) -> usize {
    magic_index(occ, mask, *D12_MAGICS.get_unchecked(square))
}

/// The index that the build script ordered the tables by (without pext)
#[cfg(target_family = "wasm")]
#[inline(always)]
pub(super) const fn magic_index(occ: u64, mask: u64, magic: u64) -> usize {
    ((occ & mask).wrapping_mul(magic) >> (64 - mask.count_ones())) as usize
}

/// Gets the possible pawn attacks from the current position
#[inline(always)]
pub fn pawn_attacks(square: u8, color: Color) -> u64 {
    debug_assert!(square < 64);
    unsafe {
        if color.is_white() {
            *WHITE_PAWN_ATTACKS.get_unchecked(square as usize)
        } else {
            *BLACK_PAWN_ATTACKS.get_unchecked(square as usize)
        }
    }
}

#[inline(always)]
pub fn knight_attacks(square: u8) -> u64 {
    debug_assert!(square < 64);
    unsafe { *KNIGHT_ATTACKS.get_unchecked(square as usize) }
}

#[inline(always)]
pub fn king_attacks(square: u8) -> u64 {
    debug_assert!(square < 64);
    unsafe { *KING_ATTACKS.get_unchecked(square as usize) }
}

#[inline(always)]
pub fn hv_attacks(square: u8, occ: Bitboard) -> u64 {
    debug_assert!(square < 64);
    unsafe {
        let offset = *HV_ATTACK_OFFSETS.get_unchecked(square as usize);
        let mask = *HV_ATTACK_TABLE_MASKS.get_unchecked(square as usize);
        let index = hv_index(occ.as_u64(), mask, square as usize);
        debug_assert!(offset + index < HV_SLIDING_ATTACKS.len());
        *HV_SLIDING_ATTACKS.get_unchecked(offset + index)
    }
}

#[inline(always)]
pub fn d12_attacks(square: u8, occ: Bitboard) -> u64 {
    debug_assert!(square < 64);
    unsafe {
        let offset = *D12_ATTACK_OFFSETS.get_unchecked(square as usize);
        let mask = *D12_ATTACK_TABLE_MASKS.get_unchecked(square as usize);
        let index = d12_index(occ.as_u64(), mask, square as usize);
        debug_assert!(offset + index < D12_SLIDING_ATTACKS.len());
        *D12_SLIDING_ATTACKS.get_unchecked(offset + index)
    }
}

const fn generate_pawn_attacks(color: bool) -> [u64; 64] {
    let mut attacks = [0; 64];
    
    const_for!(rank in 0..8 => {
        const_for!(file in 0..8 => {
            let index = rank*8+file;
            let src: u64 = 1 << index;
            
            if color {
                if file != 7 { attacks[index] |= src >> 7_u64 }
                if file != 0 { attacks[index] |= src >> 9_u64 }
                
            } else {
                if file != 0 { attacks[index] |= src << 7_u64 }
                if file != 7 { attacks[index] |= src << 9_u64 }
            }
        });
    });

    attacks
}

const fn generate_knight_attacks() -> [u64; 64] {
    let mut attacks = [0; 64];

    const_for!(rank in 0..8 => {
        const_for!(file in 0..8 => {
            let index = rank*8+file;
            let src: u64 = 1 << index;
            
            if rank > 1 && file < 7 { attacks[index] |= src >> 15_u64 }
            if rank > 0 && file < 6 { attacks[index] |= src >> 6_u64 }

            if rank < 7 && file < 6 { attacks[index] |= src << 10_u64 }
            if rank < 6 && file < 7 { attacks[index] |= src << 17_u64 }

            if rank > 1 && file > 0 { attacks[index] |= src >> 17_u64 }
            if rank > 0 && file > 1 { attacks[index] |= src >> 10_u64 }
            
            if rank < 6 && file > 0 { attacks[index] |= src << 15_u64 }
            if rank < 7 && file > 1 { attacks[index] |= src << 6_u64 }
        });
    });
    
    attacks
}

const fn generate_king_attacks() -> [u64; 64] {
    let mut attacks = [0; 64];

    const_for!(rank in 0..8 => {
        const_for!(file in 0..8 => {
            let index = rank*8+file;
            let src: u64 = 1 << index;
            
            if rank > 0 { attacks[index] |= src >> 8_u64 }
            if file > 0 { attacks[index] |= src >> 1_u64 }
            if rank < 7 { attacks[index] |= src << 8_u64 }
            if file < 7 { attacks[index] |= src << 1_u64 }

            if file > 0 && rank > 0 { attacks[index] |= src >> 9_u64 }
            if file < 7 && rank > 0 { attacks[index] |= src >> 7_u64 }
            if file > 0 && rank < 7 { attacks[index] |= src << 7_u64 }
            if file < 7 && rank < 7 { attacks[index] |= src << 9_u64 }
        });
    });

    attacks
}